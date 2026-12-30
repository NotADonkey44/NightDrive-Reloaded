use super::*;
use std::fs;

fn save(root: &Path, data: &[u8]) -> Update {
    Update {
        dir: container_dir(root, "slot"),
        name: "slot".into(),
        display: None,
        changes: vec![("progress".into(), Some(data.to_vec()))],
    }
}

#[test]
fn first_update_after_missed_migration_keeps_legacy_blobs() {
    let root = crash_tests::scratch("missed-migration");
    let old = root.join("slot");
    fs::create_dir(&old).unwrap();
    fs::write(old.join("settings"), b"mine").unwrap();
    fs::write(old.join(".display"), b"Chapter").unwrap();
    let update = save(&root, b"today");
    assert_eq!(update.submit(), S_OK);
    let provider = Provider { root: root.clone() };
    let slot = provider.container("slot");
    assert_eq!(
        read(&slot, None).unwrap(),
        [("progress".into(), b"today".to_vec()), ("settings".into(), b"mine".to_vec())]
    );
    assert_eq!(current(&SaveIo::default(), &slot.dir).unwrap().unwrap().display, "Chapter");
    assert_eq!(used_bytes(&SaveIo::default(), &root, None).unwrap(), 9);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn container_info_reports_a_failed_legacy_migration() {
    let root = crash_tests::scratch("legacy-info");
    let old = root.join("slot");
    fs::create_dir(&old).unwrap();
    fs::write(old.join("progress"), b"mine").unwrap();
    fs::write(old.join(".display"), [0xff]).unwrap();
    let provider = Provider { root: root.clone() };
    let info = || {
        let mut seen: Vec<(String, String, u32, u64)> = Vec::new();
        let hr = container_info(
            std::ptr::null(), &provider, c"slot".as_ptr(), (&raw mut seen).cast(), Some(collect_container),
        );
        (hr, seen)
    };
    assert_eq!(info(), (NO_ACCESS, Vec::new()));
    assert_eq!(fs::read(old.join("progress")).unwrap(), b"mine");

    fs::write(old.join(".display"), b"Chapter").unwrap();
    assert_eq!(info(), (S_OK, vec![("slot".into(), "Chapter".into(), 1, 4)]));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn delete_does_not_leave_a_legacy_slot_to_come_back() {
    let root = crash_tests::scratch("legacy-delete");
    let old = root.join("slot");
    fs::create_dir(&old).unwrap();
    fs::write(old.join("a"), b"old").unwrap();
    assert_eq!(delete(&root, "slot"), S_OK);
    assert!(containers(&SaveIo::default(), &root, None).unwrap().is_empty());
    assert_eq!(save(&root, b"fresh").submit(), S_OK);
    assert_eq!(used_bytes(&SaveIo::default(), &root, None).unwrap(), 5);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn failed_publication_clears_only_its_stage_and_preserves_the_previous_save() {
    let root = crash_tests::scratch("rename-refused");
    let old = save(&root, b"old");
    assert_eq!(old.submit(), S_OK);
    let dir = &old.dir;
    let occupied = dir.join("v2");
    fs::create_dir(&occupied).unwrap();
    fs::write(occupied.join("other"), b"unrelated").unwrap();
    let blobs = [("a", Source::Kept(dir.join("v1/0"))), ("b", Source::Data(b"next"))];
    let publish = || commit(&SaveIo::default(), dir, 2, "slot", "", &blobs);
    assert!(publish().is_err());
    assert_eq!(fs::read(dir.join("v1/0")).unwrap(), b"old");
    assert_eq!(fs::read(occupied.join("other")).unwrap(), b"unrelated");
    assert!(!dir.join("v2.new").exists());
    fs::remove_dir_all(occupied).unwrap();
    publish().unwrap();
    assert_eq!(fs::read(dir.join("v2/0")).unwrap(), b"old");
    assert_eq!(fs::read(dir.join("v2/1")).unwrap(), b"next");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_missing_provider_is_not_an_empty_disk_or_a_successful_delete() {
    let root = crash_tests::scratch("moved");
    let missing = root.join("missing");
    assert_eq!(save(&missing, b"new").submit(), NO_ACCESS);
    assert_eq!(delete(&missing, "slot"), NO_ACCESS);
    assert!(!missing.exists());
    fs::create_dir(&missing).unwrap();
    assert_eq!(save(&missing, b"new").submit(), S_OK);
    fs::remove_dir_all(root).unwrap();
}

#[cfg(windows)]
#[test]
fn a_held_stage_does_not_block_the_next_save() {
    use std::os::windows::fs::OpenOptionsExt;
    let root = crash_tests::scratch("blocked-stage");
    let old = save(&root, b"old");
    assert_eq!(old.submit(), S_OK);
    let stale = old.dir.join("v2.new");
    fs::create_dir(&stale).unwrap();
    fs::write(stale.join("0"), b"partial").unwrap();
    let held = fs::OpenOptions::new().read(true).share_mode(0).open(stale.join("0")).unwrap();
    assert_eq!(save(&root, b"new").submit(), S_OK);
    assert_eq!(fs::read(old.dir.join("v2/0")).unwrap(), b"new");
    drop(held);
    let slot = Provider { root: root.clone() }.container("slot");
    assert_eq!(read(&slot, None).unwrap()[0].1, b"new");
    assert!(!stale.exists());
    fs::remove_dir_all(root).unwrap();
}

#[cfg(windows)]
#[test]
fn a_locked_manifest_is_not_an_empty_blob_list() {
    use std::os::windows::fs::OpenOptionsExt;
    extern "system" fn count(_: *const BlobInfo, context: *mut c_void) -> bool {
        // SAFETY: the synchronous caller passes its live, exclusive counter.
        unsafe { *context.cast::<usize>() += 1 };
        true
    }
    let root = crash_tests::scratch("locked-enumeration");
    assert_eq!(save(&root, b"old").submit(), S_OK);
    let slot = Provider { root: root.clone() }.container("slot");
    let enumerate = || {
        let mut n = 0usize;
        let hr = enumerate_blobs(
            std::ptr::null(), &slot, std::ptr::null(), (&raw mut n).cast(), Some(count),
        );
        (hr, n)
    };
    let held = fs::OpenOptions::new()
        .read(true).share_mode(0).open(slot.dir.join("v1/manifest")).unwrap();
    assert_eq!(enumerate(), (NO_ACCESS, 0));
    drop(held);
    assert_eq!(enumerate(), (S_OK, 1));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn deleting_a_slot_and_scanning_again_leave_encoded_lookalikes_alone() {
    let root = crash_tests::scratch("legacy-alias");
    let update = save(&root, b"current");
    assert_eq!(update.submit(), S_OK);
    let other = root.join("%73lot");
    fs::create_dir(&other).unwrap();
    fs::write(other.join("copy"), b"unrelated").unwrap();

    assert_eq!(delete(&root, "slot"), S_OK);
    assert!(!update.dir.exists());
    assert_eq!(fs::read(other.join("copy")).unwrap(), b"unrelated");

    let real = root.join("path%2Fslot");
    fs::create_dir(&real).unwrap();
    fs::write(real.join("progress"), b"mine").unwrap();
    let slots = containers(&SaveIo::default(), &root, None).unwrap();
    assert_eq!(slots.len(), 1);
    assert_eq!(slots[0].name, "path/slot");
    assert_eq!(fs::read(other.join("copy")).unwrap(), b"unrelated");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn legacy_cleanup_leaves_names_the_save_api_cannot_write() {
    let root = crash_tests::scratch("legacy-invalid-names");
    let other = root.join("family%20photos");
    let slot = root.join("slot");
    fs::create_dir(&other).unwrap();
    fs::create_dir(&slot).unwrap();
    fs::write(other.join("copy"), b"unrelated").unwrap();
    fs::write(slot.join("my%20data"), b"save").unwrap();
    fs::write(slot.join("my%00data"), b"backup").unwrap();

    // A space is allowed in a blob name, but not in the slot name.
    let io = SaveIo::default();
    let found = containers(&io, &root, None).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].name, "slot");
    let provider = Provider { root: root.clone() };
    assert_eq!(read(&provider.container("slot"), None).unwrap(), [("my data".into(), b"save".to_vec())]);
    assert_eq!(delete(&root, "slot"), S_OK);
    assert!(containers(&io, &root, None).unwrap().is_empty());
    assert_eq!(fs::read(other.join("copy")).unwrap(), b"unrelated");
    assert_eq!(fs::read(slot.join("my%00data")).unwrap(), b"backup");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn two_encodings_of_one_legacy_name_are_ambiguous() {
    // Supply directory entries directly so this also runs on case-insensitive volumes.
    let entry = |file: &str| (legacy_slot(file).expect("valid encoded slot"), PathBuf::from(file));
    let mut files = vec![entry("path%2fslot"), entry("other"), entry("path%2FSlot")];
    check_legacy_names(&mut files).unwrap();
    assert_eq!(files[2].0, "path/slot");
    files.insert(0, entry("path%2Fslot"));
    let err = check_legacy_names(&mut files).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("duplicate"));

    let root = crash_tests::scratch("legacy-case");
    let lower = root.join("path%2fslot");
    let upper = root.join("path%2Fslot");
    fs::create_dir(&lower).unwrap();
    fs::write(lower.join("progress"), b"first").unwrap();
    let io = SaveIo::default();
    assert_eq!(legacy_dir(&io, &root, "path/slot").unwrap(), Some(lower.clone()));
    if !upper.exists() {
        fs::create_dir(&upper).unwrap();
        fs::write(upper.join("progress"), b"second").unwrap();
        assert_eq!(delete(&root, "path/slot"), NO_ACCESS);
        assert_eq!(containers(&io, &root, None).unwrap_err().kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(fs::read(lower.join("progress")).unwrap(), b"first");
        assert_eq!(fs::read(upper.join("progress")).unwrap(), b"second");
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn legacy_cleanup_never_discards_files_it_skipped_during_migration() {
    let root = crash_tests::scratch("legacy-extra");
    let backup = root.join("backup/slot/v1");
    fs::create_dir_all(&backup).unwrap();
    fs::write(backup.join("0"), b"copy").unwrap();
    let old = root.join("slot");
    fs::create_dir(&old).unwrap();
    fs::write(old.join("progress"), b"old").unwrap();
    fs::write(old.join("manual.bak"), b"mine").unwrap();

    let io = SaveIo::default();
    let found = containers(&io, &root, None).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(fs::read(found[0].version.join("0")).unwrap(), b"old");
    assert_eq!(fs::read(backup.join("0")).unwrap(), b"copy");
    assert_eq!(fs::read(old.join("manual.bak")).unwrap(), b"mine");

    fs::write(old.join("progress"), b"duplicate").unwrap();
    assert_eq!(containers(&io, &root, None).unwrap().len(), 1);
    assert!(!old.join("progress").exists());
    assert_eq!(delete(&root, "slot"), S_OK);
    assert!(containers(&io, &root, None).unwrap().is_empty());
    assert_eq!(fs::read(old.join("manual.bak")).unwrap(), b"mine");
    assert_eq!(fs::read(backup.join("0")).unwrap(), b"copy");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_staging_name_only_belongs_to_a_verified_slot() {
    let root = crash_tests::scratch("staging-owner");
    let other = root.join("backups~2026/v2.new");
    let real = container_dir(&root, "slot").join("v2.new");
    for staged in [&other, &real] {
        fs::create_dir_all(staged).unwrap();
        fs::write(staged.join("0"), b"copy").unwrap();
    }
    assert_eq!(save(&root, b"now").submit(), S_OK);
    assert!(!real.exists());
    assert_eq!(fs::read(other.join("0")).unwrap(), b"copy");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn stale_cleanup_ignores_unrelated_folders() {
    let root = crash_tests::scratch("old-copies");
    let other = root.join("photos.gone");
    let deleted = container_dir(&root, "old").with_extension("gone");
    let decoy = root.join("backup~0123456789abcdef.gone");
    let long = "a".repeat(READABLE + 1);
    let truncated = container_dir(&root, &long).with_extension("gone");
    commit(&SaveIo::default(), &truncated, 1, &long, "", &[]).unwrap();
    for dir in [&other, &deleted, &decoy] {
        fs::create_dir(dir).unwrap();
        fs::write(dir.join("0"), b"copy").unwrap();
    }
    assert_eq!(save(&root, b"now").submit(), S_OK);
    assert!(!deleted.exists());
    assert!(!truncated.exists());
    assert_eq!(fs::read(decoy.join("0")).unwrap(), b"copy");
    assert_eq!(fs::read(other.join("0")).unwrap(), b"copy");
    fs::remove_dir_all(root).unwrap();
}

#[cfg(windows)]
#[test]
fn a_held_legacy_copy_cannot_resurrect_a_deleted_slot() {
    use std::os::windows::fs::OpenOptionsExt;
    let root = crash_tests::scratch("held-legacy");
    let slot = save(&root, b"current");
    assert_eq!(slot.submit(), S_OK);
    let old = root.join("slot");
    fs::create_dir(&old).unwrap();
    fs::write(old.join("progress"), b"old").unwrap();
    let held = fs::OpenOptions::new().read(true).share_mode(1).open(old.join("progress")).unwrap();
    assert_eq!(delete(&root, "slot"), NO_ACCESS);
    assert_eq!(fs::read(slot.dir.join("v1/0")).unwrap(), b"current");
    drop(held);
    assert_eq!(delete(&root, "slot"), S_OK);
    assert!(containers(&SaveIo::default(), &root, None).unwrap().is_empty());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_denied_hard_link_leaves_the_retry_budget_for_publication() {
    let root = crash_tests::scratch("denied-link");
    let old = root.join("old");
    fs::write(&old, b"keep").unwrap();
    let io = SaveIo::default();
    let attempts = std::cell::Cell::new(0);
    stage_kept(
        &io, &root, &[("progress", Source::Kept(old))], 0,
        |_, _| {
            attempts.set(attempts.get() + 1);
            Err(std::io::Error::from_raw_os_error(5))
        },
        |_| Ok(u64::MAX),
    ).unwrap();
    assert_eq!(attempts.get(), 1);
    assert!(io.deadline.get().is_none());
    assert_eq!(fs::read(root.join("0")).unwrap(), b"keep");
    fs::remove_dir_all(root).unwrap();
}
