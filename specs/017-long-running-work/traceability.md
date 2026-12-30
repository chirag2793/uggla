# Traceability: 017 Long-running work

| Requirement | Verified by |
| --- | --- |
| FR-001 | `crates/uggla-computer/src/undo_journal.rs` (`it_survives_a_restart`, `only_the_most_recent_writes_are_kept`, `an_undo_belongs_to_one_bot`), `crates/uggla-computer/src/sandbox.rs` (undo tests, Linux) |
| FR-002 | `crates/uggla-runtime/src/agent_loop.rs` (`retry_tests`), `crates/uggla-agent/tests/long_running_api.rs` (`a_temporary_model_error_is_retried_and_the_run_still_finishes`, `a_permanent_model_error_is_not_retried`) |
| FR-003 | `crates/uggla-agent/src/long_running.rs` (`only_a_running_unpaused_job_without_progress_is_stuck`), `apps/web/src/features/tasks/longRunning.test.tsx` (stalled notice and restart) |
| FR-004 | `apps/web/src/features/tasks/longRunning.test.tsx` (job notifications) |
| FR-005 | `crates/uggla-agent/src/long_running.rs` (`a_job_whose_approval_ran_out_of_time_is_stopped_not_left_waiting`) |
| FR-006 | `crates/uggla-agent/src/long_running.rs` (`a_budget_warns_at_eighty_percent_counting_what_is_held`, `a_forecast_uses_history_once_there_is_enough`), `crates/uggla-agent/tests/long_running_api.rs` (`progress_forecast_and_results_describe_a_job`), `apps/web/src/features/chat/ConversationPanel.test.tsx` |
| FR-007 | `crates/uggla-agent/tests/long_running_api.rs` (`a_paused_run_stops_at_its_next_step_and_resumes_where_it_was`), `tests/contract/long_running_017.rs`, `apps/web/src/features/tasks/longRunning.test.tsx` |
| FR-008 | `crates/uggla-agent/src/long_running.rs` (`outputs_come_from_file_writes_and_pages_only`, `links_are_found_once_without_trailing_punctuation`), `apps/web/src/features/tasks/longRunning.test.tsx` |
| FR-009 | `crates/uggla-runtime/src/session_memory.rs` (summary trigger tests), `crates/uggla-agent/tests/long_running_api.rs` (`a_summary_replaces_the_messages_it_covers`, `a_long_conversation_is_summarised_and_the_summary_stands_in_for_old_messages`) |
| FR-010 | `crates/uggla-agent/tests/long_running_api.rs` (`notes_are_kept_shown_to_the_bot_and_editable`), `apps/web/src/features/chat/ConversationPanel.test.tsx` |
| FR-011 | `crates/uggla-agent/tests/long_running_api.rs` (notes and summary tests check the request the model receives) |
| FR-012 | `crates/uggla-agent/tests/long_running_api.rs` (`a_conversation_can_be_branched_handed_over_exported_searched_and_timed`), `apps/web/src/features/chat/ConversationPanel.test.tsx` (`branchPointBefore`, branching) |
| FR-013 | Covered by 013: `seal_and_store_profile` / `restore_profile_from_store` and persistent workspaces |
| FR-014 | `crates/uggla-agent/tests/long_running_api.rs` (branch, hand-over, export, search and timeline test), `crates/uggla-runtime/src/session_memory.rs` (`a_snippet_shows_the_match_in_context_without_splitting_characters`), `apps/web/src/features/chat/ConversationPanel.test.tsx` |
| FR-015 | `crates/uggla-agent/tests/long_running_api.rs` (branch, hand-over, export, search and timeline test) |
| FR-016 | `crates/uggla-store-sqlite/src/repo_003.rs`, `crates/uggla-store-pg/src/repo_003.rs` (erasure purge) |
| SC-001 | `crates/uggla-agent/tests/long_running_api.rs` |
| SC-002 | `crates/uggla-agent/tests/long_running_api.rs`, `tests/contract/long_running_017.rs` |
| SC-003 | `crates/uggla-agent/tests/long_running_api.rs` |
| SC-004 | `crates/uggla-computer/src/undo_journal.rs` |
| SC-005 | `tests/contract/long_running_017.rs` (fixtures `tests/fixtures/schema/v017_*.sql`) |
