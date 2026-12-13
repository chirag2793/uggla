use uggla_core::policy::{
    EnterprisePolicyLock, LocalSurfaceSettings, Locked, Surface, may_enable, may_use_surface,
};

#[test]
fn lock_forbids_each_flagged_surface() {
    let all_locked = EnterprisePolicyLock {
        disable_local_pc: true,
        disable_chrome_ext: true,
        require_verified_marketplace: true,
        disable_cloud_stt: true,
        disable_windows_guest: true,
        disable_macos_guest: true,
        disable_guest_gpu: true,
    };
    for surface in [
        Surface::LocalPc,
        Surface::ChromeExt,
        Surface::UnverifiedMarketplace,
        Surface::CloudStt,
        Surface::WindowsGuest,
        Surface::MacosGuest,
        Surface::GuestGpu,
    ] {
        assert_eq!(may_enable(&all_locked, surface), Err(Locked));
        // User preference must never override an enterprise lock.
        assert_eq!(may_use_surface(&all_locked, surface, true), Err(Locked));
    }
}

#[test]
fn default_lock_allows_enabling_but_risky_surfaces_default_off() {
    let default_lock = EnterprisePolicyLock::default();
    let local_defaults = LocalSurfaceSettings::default();

    assert!(!local_defaults.local_pc_enabled);
    assert!(!local_defaults.chrome_ext_enabled);
    assert!(!local_defaults.windows_guest_enabled);
    assert!(!local_defaults.macos_guest_enabled);
    assert!(!local_defaults.guest_gpu_enabled);

    // Without explicit opt-in, extra surfaces remain off even with unlocked policy.
    assert!(!local_defaults.is_enabled(Surface::LocalPc, &default_lock));
    assert!(!local_defaults.is_enabled(Surface::ChromeExt, &default_lock));
    assert!(!local_defaults.is_enabled(Surface::WindowsGuest, &default_lock));
    assert!(!local_defaults.is_enabled(Surface::MacosGuest, &default_lock));
    assert!(!local_defaults.is_enabled(Surface::GuestGpu, &default_lock));

    // Explicit opt-in succeeds when unlocked, and is overridden to false if locked.
    let opted_in = LocalSurfaceSettings {
        local_pc_enabled: true,
        chrome_ext_enabled: true,
        cloud_stt_enabled: true,
        windows_guest_enabled: true,
        macos_guest_enabled: true,
        guest_gpu_enabled: true,
    };
    assert!(opted_in.is_enabled(Surface::LocalPc, &default_lock));
    assert!(opted_in.is_enabled(Surface::ChromeExt, &default_lock));

    let locked_pc = EnterprisePolicyLock {
        disable_local_pc: true,
        ..Default::default()
    };
    assert!(!opted_in.is_enabled(Surface::LocalPc, &locked_pc));
    assert_eq!(may_enable(&default_lock, Surface::LocalPc), Ok(()));
    assert!(opted_in.is_enabled(Surface::CloudStt, &default_lock));
    assert!(!opted_in.is_enabled(Surface::UnverifiedMarketplace, &default_lock));
    assert_eq!(
        may_use_surface(&default_lock, Surface::CloudStt, false),
        Ok(false)
    );
}

#[test]
fn edition_and_opaque_ids_work_as_expected() {
    use uggla_core::config::Edition;
    use uggla_core::ids::{ActorId, LOCAL_ORG_ID, OrgId, SandboxId, SubjectId};
    use uuid::Uuid;

    assert!(Edition::Hosted.is_hosted());
    assert!(!Edition::Hosted.is_local());
    assert!(Edition::Local.is_local());
    assert!(!Edition::Local.is_hosted());

    let u = Uuid::new_v4();
    let org = OrgId::from_uuid(u);
    assert_eq!(org.as_uuid(), u);
    assert_eq!(org.to_string(), u.to_string());
    assert_ne!(OrgId::default(), LOCAL_ORG_ID);

    let sub = SubjectId::from_uuid(u);
    assert_eq!(sub.as_uuid(), u);
    assert_eq!(sub.to_string(), u.to_string());
    assert_ne!(SubjectId::default().as_uuid(), Uuid::nil());

    let act = ActorId::from_uuid(u);
    assert_eq!(act.as_uuid(), u);
    assert_eq!(act.to_string(), u.to_string());
    assert_ne!(ActorId::default().as_uuid(), Uuid::nil());

    let sbx = SandboxId::from_uuid(u);
    assert_eq!(sbx.as_uuid(), u);
    assert_eq!(sbx.to_string(), u.to_string());
    assert_ne!(SandboxId::default().as_uuid(), Uuid::nil());
}

#[test]
fn surfaces_keep_their_database_names() {
    for (surface, name) in [
        (Surface::LocalPc, "local_pc"),
        (Surface::ChromeExt, "chrome_ext"),
        (Surface::WindowsGuest, "windows_guest"),
        (Surface::MacosGuest, "macos_guest"),
        (Surface::GuestGpu, "guest_gpu"),
    ] {
        assert_eq!(surface.as_db_str(), Some(name));
        assert_eq!(Surface::from_db_str(name), Some(surface));
    }
    assert_eq!(Surface::UnverifiedMarketplace.as_db_str(), None);
    assert_eq!(Surface::CloudStt.as_db_str(), None);
    assert_eq!(Surface::from_db_str("cloud_stt"), None);
}
