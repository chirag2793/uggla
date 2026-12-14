use std::sync::Arc;
use std::time::Duration;

use chrono::{Duration as ChronoDuration, Utc};
use futures_util::StreamExt;
use tokio_util::sync::CancellationToken;
use uggla_core::{BlockReason, OrgResidency, ProviderZdrMetadata, Region, Waiver, ZdrStatus};
use uggla_llm::{
    ChatMessage, CompletionRequest, Delta, FakeProvider, FakeResponse, FinishReason, LlmError,
    ProviderCallContext, ProviderKind, Role, stream_with_fallback, stream_with_guard,
};
use uuid::Uuid;

fn basic_req() -> CompletionRequest {
    CompletionRequest {
        model: "test-model".into(),
        system: None,
        messages: vec![ChatMessage {
            role: Role::User,
            content: "hi".into(),
            tool_call_id: None,
            tool_calls: vec![],
            images: Vec::new(),
        }],
        tools: vec![],
        max_tokens: None,
        temperature: None,
        enable_vision: false,
    }
}

#[tokio::test]
async fn decide_provider_blocks_non_eu_or_byo_and_allows_with_valid_waiver() {
    let now = Utc::now();
    let req = basic_req();

    // Missing metadata -> blocked fail-closed
    let missing_meta = FakeProvider::new(None);
    let ctx_eu = ProviderCallContext {
        org_residency: OrgResidency::Eu,
        waiver: None,
        now,
    };
    let err = match stream_with_guard(
        &missing_meta,
        &ctx_eu,
        req.clone(),
        CancellationToken::new(),
    )
    .await
    {
        Ok(_) => panic!("expected MissingMetadata block"),
        Err(e) => e,
    };
    assert_eq!(
        err,
        LlmError::ResidencyBlocked(BlockReason::MissingMetadata)
    );
    assert!(missing_meta.recorded_calls().await.is_empty());

    // Non-EU without waiver -> NonEuRegion
    let us_provider = FakeProvider::new(Some(ProviderZdrMetadata {
        region: Region::NonEu("us-east-1".into()),
        zdr_status: ZdrStatus::PlatformManagedZdr,
    }));
    let err2 = match stream_with_guard(&us_provider, &ctx_eu, req.clone(), CancellationToken::new())
        .await
    {
        Ok(_) => panic!("expected NonEuRegion block"),
        Err(e) => e,
    };
    assert_eq!(err2, LlmError::ResidencyBlocked(BlockReason::NonEuRegion));
    assert!(us_provider.recorded_calls().await.is_empty());

    // BYO EU unverified -> ZdrUnverified unless waiver provided
    let byo_eu = FakeProvider::new(Some(ProviderZdrMetadata {
        region: Region::EuCentral1,
        zdr_status: ZdrStatus::ByoKeyUnverified,
    }));
    let err3 =
        match stream_with_guard(&byo_eu, &ctx_eu, req.clone(), CancellationToken::new()).await {
            Ok(_) => panic!("expected ZdrUnverified block"),
            Err(e) => e,
        };
    assert_eq!(err3, LlmError::ResidencyBlocked(BlockReason::ZdrUnverified));

    // Valid waiver -> allows call
    byo_eu
        .push_response(FakeResponse::Stream {
            deltas: vec![
                Delta::Text("waived ok".into()),
                Delta::Done(FinishReason::Stop),
            ],
            per_delta_delay: Duration::from_millis(1),
        })
        .await;
    let ctx_waived = ProviderCallContext {
        org_residency: OrgResidency::Eu,
        waiver: Some(Waiver {
            signed_by: Uuid::new_v4(),
            signed_at: now - ChronoDuration::minutes(1),
        }),
        now,
    };
    let mut s = stream_with_guard(&byo_eu, &ctx_waived, req, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        s.next().await.unwrap().unwrap(),
        Delta::Text("waived ok".into())
    );
}

#[tokio::test]
async fn fallback_switches_between_calls_on_pre_call_rate_limit_and_never_mid_stream() {
    let now = Utc::now();
    let eu_meta = Some(ProviderZdrMetadata {
        region: Region::EuCentral1,
        zdr_status: ZdrStatus::PlatformManagedZdr,
    });
    let primary = Arc::new(FakeProvider::new(eu_meta.clone()).with_kind(ProviderKind::Anthropic));
    let secondary = Arc::new(FakeProvider::new(eu_meta).with_kind(ProviderKind::OpenAi));

    // Primary fails pre-call with 429 -> seamlessly selects secondary before first delta
    primary
        .push_response(FakeResponse::FailBeforeStream(LlmError::RateLimited {
            retry_after_secs: Some(5),
        }))
        .await;
    secondary
        .push_response(FakeResponse::Stream {
            deltas: vec![
                Delta::Text("fallback ok".into()),
                Delta::Done(FinishReason::Stop),
            ],
            per_delta_delay: Duration::from_millis(1),
        })
        .await;

    let ctx = ProviderCallContext {
        org_residency: OrgResidency::Eu,
        waiver: None,
        now,
    };
    let mut outcome = stream_with_fallback(
        &[primary.clone(), secondary.clone()],
        &ctx,
        basic_req(),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(outcome.selected_provider, ProviderKind::OpenAi);
    assert_eq!(outcome.failover_count, 1);
    assert_eq!(
        outcome.stream.next().await.unwrap().unwrap(),
        Delta::Text("fallback ok".into())
    );

    // Mid-stream failure must surface error cleanly and MUST NOT invoke secondary mid-call
    primary
        .push_response(FakeResponse::FailMidStream {
            before_error: vec![Delta::Text("partial".into())],
            error: LlmError::StreamParse("truncated sse".into()),
        })
        .await;
    secondary
        .push_response(FakeResponse::Stream {
            deltas: vec![
                Delta::Text("should not run".into()),
                Delta::Done(FinishReason::Stop),
            ],
            per_delta_delay: Duration::from_millis(1),
        })
        .await;

    let mut out2 = stream_with_fallback(
        &[primary, secondary.clone()],
        &ctx,
        basic_req(),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(out2.selected_provider, ProviderKind::Anthropic);
    assert_eq!(
        out2.stream.next().await.unwrap().unwrap(),
        Delta::Text("partial".into())
    );
    assert!(matches!(
        out2.stream.next().await.unwrap(),
        Err(LlmError::StreamParse(_))
    ));
    assert_eq!(secondary.recorded_calls().await.len(), 1);

    // Non-retryable pre-call error stops immediately without calling secondary
    let p_non_retry = Arc::new(
        FakeProvider::new(Some(ProviderZdrMetadata {
            region: Region::EuCentral1,
            zdr_status: ZdrStatus::PlatformManagedZdr,
        }))
        .with_kind(ProviderKind::Anthropic),
    );
    let sec_non_retry = Arc::new(
        FakeProvider::new(Some(ProviderZdrMetadata {
            region: Region::EuCentral1,
            zdr_status: ZdrStatus::PlatformManagedZdr,
        }))
        .with_kind(ProviderKind::OpenAi),
    );
    p_non_retry
        .push_response(FakeResponse::FailBeforeStream(LlmError::InvalidConfig(
            "bad model config".into(),
        )))
        .await;
    let err_non_retry = stream_with_fallback(
        &[p_non_retry, sec_non_retry.clone()],
        &ctx,
        basic_req(),
        CancellationToken::new(),
    )
    .await
    .err()
    .expect("non-retryable error must fail without fallback");
    assert!(matches!(err_non_retry, LlmError::InvalidConfig(_)));
    assert!(sec_non_retry.recorded_calls().await.is_empty());
}
