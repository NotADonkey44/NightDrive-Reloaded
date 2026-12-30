use super::*;
fn synthetic(name: &str, data: &[u8], dir: &Path) -> Update {
    Update {
        dir: dir.to_owned(),
        name: name.into(),
        display: None,
        changes: vec![("checkpoint".into(), Some(data.to_vec()))],
    }
}
fn block() -> *mut AsyncBlock {
    give(AsyncBlock {
        queue: std::ptr::null(),
        context: std::ptr::null_mut(),
        callback: None,
        internal: [0; 4],
    })
}
fn wait(b: *mut AsyncBlock) -> HRESULT {
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        let hr = xasync::XAsyncGetStatus(b, false);
        if hr != xasync::E_PENDING {
            return hr;
        }
        assert!(Instant::now() < until, "save worker didn't complete");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn admitted_save_is_pending_before_disk_and_owns_its_description() {
    // Fresh process: preserve the caller's switch state and do not mutate a
    // process-wide env variable while unrelated tests are running.
    if std::env::var_os("XGAMESAVE_FIFO_TEST_CHILD").is_none() {
        let name = format!(
            "{}::admitted_save_is_pending_before_disk_and_owns_its_description",
            module_path!().split_once("::").unwrap().1
        );
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name, "--test-threads=1"])
            .env("LARP_ASYNC_SAVE_COMMITS", "1")
            .env("XGAMESAVE_FIFO_TEST_CHILD", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed"),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        return;
    }
    assert!(*ASYNC_COMMITS);
    let root = crash_tests::scratch("bounded-snapshot");
    std::fs::create_dir_all(&root).unwrap();
    let name = "slot";
    let dir = container_dir(&root, name);
    let update = give(UpdateHandle::new(synthetic(name, b"old", &dir)));
    let first = block();
    let second = block();
    let raw = raw_saves_lock();
    let this = std::ptr::null();
    assert_eq!(submit_async(this, update, first), S_OK);
    assert_eq!(xasync::XAsyncGetStatus(first, false), xasync::E_PENDING);
    assert!(!dir.exists(), "caller must not perform save writes");
    // The real read registers its own turn between the two submissions.
    let waiter = Container {
        dir: dir.clone(),
        name: name.into(),
    };
    let observer = std::thread::spawn(move || read(&waiter, None));
    let until = Instant::now() + Duration::from_secs(60);
    while SAVE_FIFO.queued() != 2 {
        assert!(Instant::now() < until);
        std::thread::yield_now();
    }
    // The large immutable payload allocation must not be copied by a later
    // change to this handle. Compare allocations, not just decoded bytes.
    let first_blob = match get(update).unwrap() {
        UpdateHandle::Shared(u) => Arc::clone(u.changes[0].1.as_ref().unwrap()),
        _ => unreachable!(),
    };
    // Mutate and resubmit the same handle. The first write is already
    // accepted, so even a cancellation request must leave its result pending.
    assert_eq!(
        write_blob(this, update, c"new".as_ptr(), b"later".as_ptr(), 5),
        S_OK
    );
    match get(update).unwrap() {
        UpdateHandle::Shared(u) => {
            assert!(Arc::ptr_eq(&first_blob, u.changes[0].1.as_ref().unwrap()))
        }
        _ => unreachable!(),
    }
    drop(first_blob);
    assert_eq!(submit_async(this, update, second), S_OK);
    close_update(this, update);
    xasync::XAsyncCancel(first);
    assert_eq!(xasync::XAsyncGetStatus(first, false), xasync::E_PENDING);
    assert_eq!(xasync::XAsyncGetStatus(second, false), xasync::E_PENDING);
    drop(raw);
    assert_eq!(
        observer.join().unwrap().unwrap(),
        [("checkpoint".into(), b"old".to_vec())]
    );
    assert_eq!(wait(first), S_OK);
    assert_eq!(wait(second), S_OK);
    let container = Container {
        dir: dir.clone(),
        name: name.into(),
    };
    assert_eq!(
        read(&container, None).unwrap(),
        [
            ("checkpoint".into(), b"old".to_vec()),
            ("new".into(), b"later".to_vec())
        ]
    );
    assert!(dir.join("v2").is_dir(), "both FIFO writes committed");
    // Reject new version 3 while a real Windows handle excludes reads of
    // the committed manifest. A failed worker cannot displace version 2.
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(dir.join("v2/manifest"))
            .unwrap();
        let bad = give(UpdateHandle::new(synthetic(name, b"failed", &dir)));
        let failed = block();
        assert_eq!(submit_async(this, bad, failed), S_OK);
        close_update(this, bad);
        assert_eq!(wait(failed), NO_ACCESS);
        drop(lock);
        assert_eq!(read(&container, None).unwrap()[0].1, b"old");
        assert!(!dir.join("v3").exists());
        take(failed);
    }

    // A callback may make a synchronous read on the same thread while a
    // newer write is already queued. It must not be running under our turn.
    struct Observe {
        container: Container,
        done: std::sync::mpsc::Sender<Vec<u8>>,
    }
    extern "system" fn after(b: *mut AsyncBlock) {
        // SAFETY: this test owns both arguments until receipt.
        let ctx = unsafe { &*((*b).context.cast::<Observe>()) };
        let visible = read(&ctx.container, None)
            .ok()
            .and_then(|v| v.into_iter().find(|(k, _)| k == "checkpoint"))
            .map(|(_, data)| data)
            .unwrap_or_default();
        let done = ctx.done.clone();
        let _ = done.send(visible);
    }
    let (sent, received) = std::sync::mpsc::channel();
    let ctx = give(Observe {
        container: Container {
            dir: dir.clone(),
            name: name.into(),
        },
        done: sent,
    });
    let mut q = std::ptr::null();
    assert_eq!(xasync::XTaskQueueCreate(3, 3, &mut q), S_OK);
    let cb = give(AsyncBlock {
        queue: q,
        context: ctx.cast(),
        callback: Some(after),
        internal: [0; 4],
    });
    let latest = block();
    let a = give(UpdateHandle::new(synthetic(name, b"before", &dir)));
    let b = give(UpdateHandle::new(synthetic(name, b"latest", &dir)));
    let raw = raw_saves_lock();
    assert_eq!(submit_async(this, a, cb), S_OK);
    assert_eq!(submit_async(this, b, latest), S_OK);
    close_update(this, a);
    close_update(this, b);
    drop(raw);
    assert_eq!(
        received.recv_timeout(Duration::from_secs(60)).unwrap(),
        b"latest"
    );
    assert_eq!(wait(latest), S_OK);
    assert_eq!(wait(cb), S_OK);
    take(ctx);
    take(cb);
    take(latest);
    xasync::XTaskQueueCloseHandle(q);
    let p = Provider { root: root.clone() };
    assert!(p.remaining() < QUOTA);
    assert_eq!(delete(&root, name), S_OK);
    assert_eq!(read(&container, None), Err(BLOB_NOT_FOUND));
    delete_quota_capacity_and_shutdown(&root, name, &dir);
    take(first);
    take(second);
    std::fs::remove_dir_all(&root).unwrap();
}

fn wait_for_arrivals(count: usize) {
    let end = Instant::now() + Duration::from_secs(60);
    while SAVE_FIFO.queued() != count {
        assert!(
            Instant::now() < end,
            "synchronous observer did not enter the FIFO"
        );
        std::thread::yield_now();
    }
}

fn delete_quota_capacity_and_shutdown(root: &Path, name: &'static str, dir: &Path) {
    let space = storage::disk_free(root).unwrap_or(0);
    let this = std::ptr::null();
    let raw = raw_saves_lock();
    let u = give(UpdateHandle::new(synthetic(name, b"snapshot", dir)));
    let mut admitted = Vec::new();
    let first = block();
    assert_eq!(submit_async(this, u, first), S_OK);
    admitted.push(first);
    let delete_root = root.to_owned();
    let del = std::thread::spawn(move || delete(&delete_root, name));
    wait_for_arrivals(2);
    let p = Provider {
        root: root.to_owned(),
    };
    let quota = std::thread::spawn(move || p.remaining());
    wait_for_arrivals(3);
    for _ in 0..3 {
        let b = block();
        assert_eq!(submit_async(this, u, b), S_OK);
        admitted.push(b);
    }
    // One past the bound, and one made while the title ends, are not refused:
    // the title's thread writes each in its turn, as without the switch.
    let here = |data: &'static [u8]| {
        let dir = dir.to_owned();
        std::thread::spawn(move || {
            let u = give(UpdateHandle::new(synthetic(name, data, &dir)));
            let b = block();
            assert_eq!(submit_async(std::ptr::null(), u, b), S_OK);
            let hr = xasync::XAsyncGetStatus(b, false);
            close_update(std::ptr::null(), u);
            take(b);
            hr
        })
    };
    let busy = here(b"past the bound");
    wait_for_arrivals(7);
    let pending = SAVE_FIFO.seal_and_drain(Duration::ZERO).unwrap_err();
    assert_eq!(
        pending.jobs, 4,
        "what the title's own thread writes is not queued"
    );
    assert_eq!(pending.inline_writes, 1);
    assert!(pending.bytes >= 4 * 8);
    let sealed = here(b"while ending");
    wait_for_arrivals(8);
    close_update(this, u);
    drop(raw);
    assert_eq!(del.join().unwrap(), S_OK);
    let reported = quota.join().unwrap();
    // On a volume with ample disk, quota must be completely clear at this
    // exact turn after delete and before the three recreating writes.
    if space > QUOTA * 2 {
        assert_eq!(reported, QUOTA);
    } else {
        assert!(reported <= QUOTA);
    }
    assert_eq!(busy.join().unwrap(), S_OK);
    assert_eq!(sealed.join().unwrap(), S_OK);
    // The exit waits two seconds; a busy test machine may need longer for the three writes.
    drain_pending_commits();
    assert_eq!(SAVE_FIFO.seal_and_drain(Duration::from_secs(60)), Ok(()));
    for b in admitted {
        assert_eq!(wait(b), S_OK);
        take(b);
    }
    assert!(
        dir.join("v5").is_dir(),
        "three admissions and the title's own two writes followed delete"
    );
    assert!(!dir.join("v6").exists());
    let c = Container {
        dir: dir.to_owned(),
        name: name.into(),
    };
    assert_eq!(
        read(&c, None).unwrap(),
        [("checkpoint".into(), b"while ending".to_vec())]
    );
    // The title's exit functions run after the drain: a save they make is written.
    assert_eq!(here(b"after drain").join().unwrap(), S_OK);
    assert_eq!(
        read(&c, None).unwrap(),
        [("checkpoint".into(), b"after drain".to_vec())]
    );
}

#[test]
fn shutdown_drain_waits_for_fifth_inline_write_after_admitted_jobs_finish() {
    if std::env::var_os("XGAMESAVE_INLINE_DRAIN_CHILD").is_none() {
        let name = format!(
            "{}::shutdown_drain_waits_for_fifth_inline_write_after_admitted_jobs_finish",
            module_path!().split_once("::").unwrap().1
        );
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name, "--test-threads=1"])
            .env("LARP_ASYNC_SAVE_COMMITS", "1")
            .env("XGAMESAVE_INLINE_DRAIN_CHILD", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed"),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    assert!(*ASYNC_COMMITS);
    let root = crash_tests::scratch("inline-drain");
    std::fs::create_dir_all(&root).unwrap();
    let name = "slot";
    let dir = container_dir(&root, name);
    let this = std::ptr::null();
    let raw = raw_saves_lock();
    let u = give(UpdateHandle::new(synthetic(name, b"queued", &dir)));
    let mut admitted = Vec::new();
    for _ in 0..4 {
        let b = block();
        assert_eq!(submit_async(this, u, b), S_OK);
        admitted.push(b);
    }
    // Hold an observer turn right after the 4 admitted writes so the 5th inline
    // fallback write stays parked after all 4 permits have dropped (`jobs == 0`).
    wait_for_arrivals(4);
    let gate = SAVE_FIFO.observer();
    let fifth_dir = dir.clone();
    let fifth = std::thread::spawn(move || {
        let u = give(UpdateHandle::new(synthetic(name, b"fifth", &fifth_dir)));
        let b = block();
        assert_eq!(submit_async(std::ptr::null(), u, b), S_OK);
        let hr = xasync::XAsyncGetStatus(b, false);
        close_update(std::ptr::null(), u);
        take(b);
        hr
    });
    wait_for_arrivals(6);
    close_update(this, u);
    drop(raw);
    for b in admitted {
        assert_eq!(wait(b), S_OK);
        take(b);
    }
    let end = Instant::now() + Duration::from_secs(60);
    while SAVE_FIFO.pending().jobs != 0 {
        assert!(Instant::now() < end, "admitted permits did not drop");
        std::thread::yield_now();
    }
    assert_eq!(
        SAVE_FIFO.seal_and_drain(Duration::ZERO),
        Err(fifo::Pending {
            jobs: 0,
            bytes: 0,
            inline_writes: 1,
        }),
        "fifth inline write is still parked behind the gate"
    );
    drop(gate);
    assert_eq!(fifth.join().unwrap(), S_OK);
    assert_eq!(SAVE_FIFO.seal_and_drain(Duration::from_secs(60)), Ok(()));
    let c = Container {
        dir,
        name: name.into(),
    };
    assert_eq!(
        read(&c, None).unwrap(),
        [("checkpoint".into(), b"fifth".to_vec())]
    );
    std::fs::remove_dir_all(&root).unwrap();
}

/// The exit begins while `submit_async` registers its block (here in the clean-up
/// of the block's last call): that save is written on the title's thread, and
/// the drain does not end before it is.
#[test]
fn shutdown_drain_waits_for_a_save_sealed_during_registration() {
    if std::env::var_os("XGAMESAVE_SEALED_BEGIN_CHILD").is_none() {
        let name = format!(
            "{}::shutdown_drain_waits_for_a_save_sealed_during_registration",
            module_path!().split_once("::").unwrap().1
        );
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name, "--test-threads=1"])
            .env("LARP_ASYNC_SAVE_COMMITS", "1")
            .env("XGAMESAVE_SEALED_BEGIN_CHILD", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed"),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    extern "system" fn left_behind(op: u32, data: *const xasync::ProviderData) -> HRESULT {
        match op {
            // SAFETY: the runtime passes valid provider data.
            0 => xasync::XAsyncComplete(unsafe { (*data).block }, S_OK, 8), // begin
            4 => assert!(SAVE_FIFO.seal_and_drain(Duration::ZERO).is_err()), // clean-up
            _ => {}
        }
        S_OK
    }
    assert!(*ASYNC_COMMITS);
    let root = crash_tests::scratch("sealed-begin");
    let name = "slot";
    let dir = container_dir(&root, name);
    let b = block();
    let none = std::ptr::null();
    assert_eq!(
        xasync::XAsyncBegin(b, std::ptr::null_mut(), none, none.cast(), Some(left_behind)),
        S_OK
    );
    // SAFETY: our block; a title zeroes the runtime's words to use it again.
    unsafe { (*b).internal = [0; 4] };
    let raw = raw_saves_lock();
    let (at, to) = (b as usize, dir.clone());
    let save = std::thread::spawn(move || {
        let u = give(UpdateHandle::new(synthetic(name, b"last", &to)));
        let hr = submit_async(std::ptr::null(), u, at as *mut AsyncBlock);
        close_update(std::ptr::null(), u);
        hr
    });
    wait_for_arrivals(1);
    let pending = SAVE_FIFO.seal_and_drain(Duration::ZERO).unwrap_err();
    assert_eq!((pending.jobs, pending.inline_writes), (1, 0));
    drop(raw);
    assert_eq!(SAVE_FIFO.seal_and_drain(Duration::from_secs(60)), Ok(()));
    let c = Container {
        dir,
        name: name.into(),
    };
    assert_eq!(
        read(&c, None).unwrap(),
        [("checkpoint".into(), b"last".to_vec())]
    );
    assert_eq!(save.join().unwrap(), S_OK);
    assert_eq!(wait(b), S_OK);
    take(b);
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn reservation_survives_sealing_during_block_registration() {
    static FIFO: LazyLock<fifo::Fifo> = LazyLock::new(|| fifo::Fifo::new(1, 32));
    let reserved = ReservedSave {
        snapshot: Arc::new(Update {
            dir: PathBuf::new(),
            name: String::new(),
            display: None,
            changes: Vec::new(),
        }),
        permit: FIFO.reserve(16).unwrap(),
    };
    let pending = fifo::Pending {
        jobs: 1,
        bytes: 16,
        inline_writes: 0,
    };
    assert_eq!(FIFO.seal_and_drain(Duration::ZERO), Err(pending));
    let Err(inline) = reserved.activate() else {
        panic!("a sealed FIFO must not start another background worker");
    };
    assert_eq!(FIFO.seal_and_drain(Duration::ZERO), Err(pending));
    drop(inline);
    assert_eq!(FIFO.seal_and_drain(Duration::ZERO), Ok(()));
}

#[test]
fn snapshot_bound_includes_padding_for_small_shared_blobs() {
    // All headers/capacities are equal in the two descriptions. The only
    // difference charged here must be the full padded Rust allocation for
    // each Arc<[u8]>, before allocator-specific overhead.
    fn example(len: usize, count: usize, populated: bool) -> Update<Arc<[u8]>> {
        Update {
            dir: PathBuf::new(),
            name: String::new(),
            display: None,
            changes: (0..count)
                .map(|_| {
                    (
                        String::new(),
                        populated.then(|| Arc::<[u8]>::from(vec![0u8; len])),
                    )
                })
                .collect(),
        }
    }
    let word = size_of::<std::sync::atomic::AtomicUsize>();
    for len in [0, 1, 7, 8, 9, 16, 17] {
        let empty = snapshot_bytes(&example(len, 1, false)).unwrap();
        let data = snapshot_bytes(&example(len, 1, true)).unwrap();
        assert_eq!(
            data - empty,
            2 * word + len.div_ceil(word) * word,
            "payload {len}"
        );
    }
    let count = 2048;
    let empty = snapshot_bytes(&example(1, count, false)).unwrap();
    let size = snapshot_bytes(&example(1, count, true)).unwrap();
    let required = empty + count * 3 * word;
    assert_eq!(size, required);
    let fifo = fifo::Fifo::new(1, required - 1);
    assert_eq!(fifo.reserve(size).err(), Some(fifo::Refused::Busy));
    let enough = fifo::Fifo::new(1, required);
    assert!(enough.reserve(size).is_ok());
}

/// Runs the test `name` of this file alone in a new process, where `LARP_ASYNC_SAVE_COMMITS` is
/// `switch`. True in that process: the end of the saves is for good.
fn in_own_process(name: &str, switch: &str) -> bool {
    if std::env::var_os("XGAMESAVE_END_CHILD").is_some() {
        assert_eq!(*ASYNC_COMMITS, switch == "1");
        return true;
    }
    let name = format!("{}::{name}", module_path!().split_once("::").unwrap().1);
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &name, "--test-threads=1"])
        .env("LARP_ASYNC_SAVE_COMMITS", switch)
        .env("XGAMESAVE_END_CHILD", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success()
            && String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed"),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    false
}

/// The title's save of `data` on a thread of its own.
fn save_on_a_thread(name: &'static str, data: &'static [u8], dir: &Path) -> std::thread::JoinHandle<HRESULT> {
    let dir = dir.to_owned();
    std::thread::spawn(move || {
        let u = give(UpdateHandle::new(synthetic(name, data, &dir)));
        let b = block();
        assert_eq!(submit_async(std::ptr::null(), u, b), S_OK);
        wait(b)
    })
}

fn until(what: &str, done: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The newest version of the container in `dir`, read past the lock the end keeps.
fn newest(dir: &Path, name: &str) -> Vec<u8> {
    let version = current_named(&SaveIo::default(), dir, name).unwrap().unwrap();
    assert_eq!(version.blobs.len(), 1);
    std::fs::read(version.blob(0)).unwrap()
}

#[test]
fn the_end_finishes_the_saves_taken_in_and_begins_no_other() {
    if !in_own_process("the_end_finishes_the_saves_taken_in_and_begins_no_other", "1") {
        return;
    }
    let root = crash_tests::scratch("end-joined");
    std::fs::create_dir_all(&root).unwrap();
    let (name, this) = ("slot", std::ptr::null());
    let dir = container_dir(&root, name);
    // Four saves taken in to be written later and a fifth its own thread writes, none begun.
    let raw = raw_saves_lock();
    let u = give(UpdateHandle::new(synthetic(name, b"queued", &dir)));
    let blocks: Vec<_> = (0..4).map(|_| block()).collect();
    for &b in &blocks {
        assert_eq!(submit_async(this, u, b), S_OK);
    }
    until("the four are in the line", || SAVE_FIFO.queued() == 4);
    let fifth = save_on_a_thread(name, b"fifth", &dir);
    wait_for_arrivals(5);
    let end = std::thread::spawn(|| finish_by(Instant::now() + Duration::from_secs(120)));
    until("the end began", || ENDING.load(Ordering::SeqCst));
    // From that very moment on, not a little later.
    assert!(matches!(SAVE_FIFO.admit(Some(1)), fifo::Admission::Closed));
    assert!(matches!(SAVE_FIFO.admit(None), fifo::Admission::Closed));
    // A save, and a container taken away, from the time the end has begun.
    let _late = save_on_a_thread(name, b"late", &dir);
    until("the late save waits", || LATE.load(Ordering::SeqCst) == 1);
    let gone = root.clone();
    let _gone = std::thread::spawn(move || delete(&gone, name));
    until("the deletion waits", || LATE.load(Ordering::SeqCst) == 2);
    drop(raw);
    assert!(end.join().unwrap(), "all that was taken in is written");
    for b in blocks {
        assert_eq!(wait(b), S_OK);
    }
    assert_eq!(fifth.join().unwrap(), S_OK);
    assert_eq!(newest(&dir, name), b"fifth");
    assert!(SAVES.try_lock().is_err(), "the lock is kept to the end of the process");
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn the_end_waits_for_the_save_being_written_and_lets_no_waiting_one_begin() {
    if !in_own_process("the_end_waits_for_the_save_being_written_and_lets_no_waiting_one_begin", "0") {
        return;
    }
    let root = crash_tests::scratch("end-plain");
    std::fs::create_dir_all(&root).unwrap();
    let name = "slot";
    let dir = container_dir(&root, name);
    // This thread is in the middle of a save; another waits for its turn.
    let raw = raw_saves_lock();
    let _next = save_on_a_thread(name, b"next", &dir);
    let end = std::thread::spawn(|| finish_by(Instant::now() + Duration::from_secs(120)));
    until("the end began", || ENDING.load(Ordering::SeqCst));
    assert_eq!(synthetic(name, b"begun", &dir).submit_locked(), S_OK);
    assert!(!end.is_finished(), "ended in the middle of a save");
    drop(raw);
    assert!(end.join().unwrap());
    assert_eq!(newest(&dir, name), b"begun");
    assert!(SAVES.try_lock().is_err(), "the lock is kept to the end of the process");
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn both_waits_of_the_end_share_one_limit() {
    if !in_own_process("both_waits_of_the_end_share_one_limit", "1") {
        return;
    }
    let root = crash_tests::scratch("end-limit");
    std::fs::create_dir_all(&root).unwrap();
    let dir = container_dir(&root, "slot");
    // The orderly way out still writes what comes after it.
    drain_pending_commits();
    assert_eq!(save_on_a_thread("slot", b"after the drain", &dir).join().unwrap(), S_OK);
    // A save that never gets on: neither wait can succeed.
    let raw = raw_saves_lock();
    let _stuck = save_on_a_thread("slot", b"stuck", &dir);
    wait_for_arrivals(1);
    let (limit, start) = (Duration::from_secs(4), Instant::now());
    assert!(!finish_by(start + limit));
    assert!(start.elapsed() >= limit);
    assert!(start.elapsed() < limit * 2, "each wait had a limit of its own");
    // Once the time is up there is one look and no wait.
    assert!(last_turn(&SAVES, start).is_none());
    assert_eq!(newest(&dir, "slot"), b"after the drain");
    drop(raw);
    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn refused_block_neither_writes_nor_deletes_a_slot() {
    let root = crash_tests::scratch("busy-block");
    let dir = container_dir(&root, "slot");
    let provider = Provider { root: root.clone() };
    let old = synthetic("slot", b"old", &dir);
    assert_eq!(old.submit(), S_OK);
    let update = UpdateHandle::Plain(synthetic("slot", b"new", &dir));
    let this = std::ptr::null();
    let b = block();
    let id = (&raw const QUOTA_CALL).cast();
    assert_eq!(xasync::finished_with(b, id, Ok(xasync::bytes(42i64))), S_OK);
    for busy in [std::ptr::null_mut(), b] {
        assert_eq!(submit_async(this, &update, busy), E_INVALIDARG);
        assert_eq!(std::fs::read(dir.join("v1/0")).unwrap(), b"old");
        assert_eq!(delete_async(this, &provider, c"slot".as_ptr(), busy), E_INVALIDARG);
        assert_eq!(std::fs::read(dir.join("v1/0")).unwrap(), b"old");
    }
    let mut quota = 0;
    assert_eq!(quota_result(this, b, &mut quota), S_OK);
    assert_eq!(quota, 42);
    assert_eq!(submit_async(this, &update, b), S_OK);
    assert_eq!(submit_result(this, b), S_OK);
    assert_eq!(std::fs::read(dir.join("v2/0")).unwrap(), b"new");
    assert_eq!(delete_async(this, &provider, c"slot".as_ptr(), b), S_OK);
    assert_eq!(delete_result(this, b), S_OK);
    assert!(!dir.exists());
    take(b);
    std::fs::remove_dir_all(root).unwrap();
}
