use super::*;

/// Register a no-result operation before `prepare` accepts its owned work.
/// Reusing a busy block never accepts a job. Preparing/dispatching a job
/// may fail: retire only the original call and drop its captured resources
/// before running a completion routine. Neither path publishes early success.
pub(crate) fn pending_status<W>(
    block: *mut AsyncBlock,
    identity: *const c_void,
    spawn_failed: impl FnOnce(std::io::Error),
    prepare: impl FnOnce() -> Result<W, HRESULT>,
) -> HRESULT
where
    W: FnOnce() -> HRESULT + Send + 'static,
{
    pending_status_on(
        block,
        identity,
        || {
            prepare().map(|work| {
                move || {
                    larp_tracy::thread_name("xasync: game save");
                    super::super::placement::title_thread();
                    work()
                }
            })
        },
        |job| {
            std::thread::Builder::new()
                .name("XGameSave commit".into())
                .spawn(job)
                .map(|_| ())
                .map_err(|error| {
                    spawn_failed(error);
                    E_OUTOFMEMORY
                })
        },
    )
}

/// Claim a save's block before changing any files, even on the caller's thread.
/// The work drops its disk turn before completion can reenter the title.
pub(crate) fn inline_status(
    block: *mut AsyncBlock,
    identity: *const c_void,
    work: impl FnOnce() -> HRESULT,
) -> HRESULT {
    let token = match register(block, identity) {
        Ok(token) => token,
        Err(hr) => return hr,
    };
    let hr = work();
    complete_with_context(block, Arc::as_ptr(&token) as usize, hr, 0);
    S_OK
}

fn register(block: *mut AsyncBlock, identity: *const c_void) -> Result<Arc<()>, HRESULT> {
    extern "system" fn provider(op: u32, data: *const ProviderData) -> HRESULT {
        if op == OP_CLEANUP {
            // SAFETY: exactly one raw strong reference belongs to this provider.
            let context = unsafe { (*data).context.cast::<()>() };
            // SAFETY: CLEANUP consumes the provider reference exactly once.
            drop(unsafe { Arc::from_raw(context) });
        }
        S_OK
    }
    // Keep a live identity through registration and completion, even on block reuse.
    let identity_token = Arc::new(());
    let context = Arc::into_raw(identity_token.clone());
    let hr = begin(
        block,
        context.cast_mut().cast(),
        identity,
        Some(provider),
        Cancellation::FinishSave,
    );
    if hr < 0 {
        // Refused before registration: the provider will not receive CLEANUP.
        // SAFETY: begin refused the raw reference from into_raw above.
        drop(unsafe { Arc::from_raw(context) });
        return Err(hr);
    }
    Ok(identity_token)
}

fn pending_status_on<W>(
    block: *mut AsyncBlock,
    identity: *const c_void,
    prepare: impl FnOnce() -> Result<W, HRESULT>,
    dispatch: impl FnOnce(Box<dyn FnOnce() + Send>) -> Result<(), HRESULT>,
) -> HRESULT
where
    W: FnOnce() -> HRESULT + Send + 'static,
{
    let identity_token = match register(block, identity) {
        Ok(token) => token,
        Err(hr) => return hr,
    };
    let id = Arc::as_ptr(&identity_token) as usize;
    let address = block as usize;
    let dispatched = prepare().and_then(|work| {
        let worker_token = identity_token.clone();
        dispatch(Box::new(move || {
            // FnOnce releases the save's turn and snapshot before this can
            // invoke an immediate title completion (which may call us again).
            // In an unwinding build an unexpected worker failure releases
            // the owned work before failing its call. Never wrap a title
            // completion routine or leave an accepted operation pending.
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or(E_FAIL);
            complete_with_context(
                address as *mut AsyncBlock,
                Arc::as_ptr(&worker_token) as usize,
                result,
                0,
            );
        }))
    });
    if let Err(hr) = dispatched {
        complete_with_context(block, id, hr, 0);
    }
    S_OK
}

#[cfg(test)]
mod pending_save_tests {
    use super::*;
    fn block() -> AsyncBlock {
        AsyncBlock {
            queue: std::ptr::null(),
            context: std::ptr::null_mut(),
            callback: None,
            internal: [0; 4],
        }
    }

    #[test]
    fn cancellation_waits_for_the_accepted_write_before_block_reuse() {
        let mut b = block();
        let id = std::ptr::null();
        let mut tasks: Vec<Box<dyn FnOnce() + Send>> = Vec::new();
        let writes = Arc::new(AtomicUsize::new(0));
        let copy = writes.clone();
        assert_eq!(
            pending_status_on(
                &mut b,
                id,
                || Ok(move || {
                    copy.fetch_add(1, Ordering::SeqCst);
                    S_OK
                }),
                |f| {
                    tasks.push(f);
                    Ok(())
                }
            ),
            S_OK
        );
        assert_eq!(XAsyncGetStatus(&mut b, false), E_PENDING);
        XAsyncCancel(&mut b);
        assert_eq!(XAsyncGetStatus(&mut b, false), E_PENDING);
        assert_eq!(inline_status(&mut b, id, || panic!("still busy")), E_INVALIDARG);
        tasks.remove(0)();
        assert_eq!(writes.load(Ordering::SeqCst), 1);
        assert_eq!(XAsyncGetStatus(&mut b, false), S_OK);
        assert_eq!(
            pending_status_on(
                &mut b,
                id,
                || Ok(|| E_FAIL),
                |f| {
                    tasks.push(f);
                    Ok(())
                }
            ),
            S_OK
        );
        assert_eq!(XAsyncGetStatus(&mut b, false), E_PENDING);
        tasks.remove(0)();
        assert_eq!(XAsyncGetStatus(&mut b, false), E_FAIL);
    }

    #[test]
    fn late_provider_calls_cannot_finish_a_save_on_a_reused_block() {
        extern "system" fn idle(_: u32, _: *const ProviderData) -> HRESULT {
            S_OK
        }

        let mut b = block();
        assert_eq!(XTaskQueueCreate(3, 3, &mut b.queue), S_OK);
        let address = &raw mut b;
        let id = std::ptr::null();
        let start = || XAsyncBegin(address, std::ptr::null_mut(), id, std::ptr::null(), Some(idle));
        assert_eq!(start(), S_OK);
        XAsyncCancel(address);
        assert_eq!(XAsyncGetStatus(address, false), E_ABORT);

        // The previous provider may still have the address. On an immediate
        // queue even a stray DoWork would publish success before the write.
        let mut job = None;
        assert_eq!(pending_status_on(address, id, || Ok(|| E_FAIL), |work| {
            job = Some(work);
            Ok(())
        }), S_OK);
        XAsyncComplete(address, S_OK, 0);
        assert_eq!(XAsyncGetStatus(address, false), E_PENDING);
        assert_eq!(XAsyncSchedule(address, 0), E_INVALIDARG);
        assert_eq!(XAsyncGetStatus(address, false), E_PENDING);
        job.expect("the save was dispatched")();
        assert_eq!(XAsyncGetStatus(address, false), E_FAIL);

        // Both operations still work for a normal provider.
        assert_eq!(start(), S_OK);
        assert_eq!(XAsyncSchedule(address, 0), S_OK);
        assert_eq!(XAsyncGetStatus(address, false), S_OK);
        assert_eq!(start(), S_OK);
        XAsyncComplete(address, E_ABORT, 0);
        assert_eq!(XAsyncGetStatus(address, false), E_ABORT);
        XTaskQueueCloseHandle(b.queue);
    }

    #[test]
    fn invalid_block_or_dispatch_failure_never_commits() {
        let mut b = block();
        let id = std::ptr::null();
        let mut tasks = Vec::new();
        assert_eq!(
            pending_status_on(
                &mut b,
                id,
                || Ok(|| S_OK),
                |f| {
                    tasks.push(f);
                    Ok(())
                }
            ),
            S_OK
        );
        assert_eq!(
            pending_status_on(
                &mut b,
                id,
                || -> Result<fn() -> HRESULT, _> {
                    panic!("busy block must not accept a snapshot")
                },
                |_| unreachable!()
            ),
            E_INVALIDARG
        );
        tasks.pop().unwrap()();
        let held = Arc::new(());
        let snapshot = held.clone();
        assert_eq!(
            pending_status_on(
                &mut b,
                id,
                || Ok(move || {
                    drop(snapshot);
                    panic!("failed dispatch must not write")
                }),
                |_| Err(E_OUTOFMEMORY)
            ),
            S_OK
        );
        assert_eq!(Arc::strong_count(&held), 1);
        assert_eq!(XAsyncGetStatus(&mut b, false), E_OUTOFMEMORY);
        assert_eq!(
            pending_status_on(
                &mut b,
                id,
                || Err::<fn() -> HRESULT, _>(E_FAIL),
                |_| unreachable!()
            ),
            S_OK
        );
        assert_eq!(XAsyncGetStatus(&mut b, false), E_FAIL);
    }
    #[cfg(panic = "unwind")]
    #[test]
    fn panicking_work_releases_its_snapshot_and_finishes_only_its_call() {
        let id = std::ptr::null();
        let mut b = block();
        let owner = Arc::new(());
        let captured = owner.clone();
        let mut tasks = Vec::new();
        assert_eq!(
            pending_status_on(
                &mut b,
                id,
                || Ok(move || {
                    let _snapshot = captured;
                    panic!("injected worker failure, no file touched")
                }),
                |f| {
                    tasks.push(f);
                    Ok(())
                }
            ),
            S_OK
        );
        let caught =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(tasks.pop().unwrap())).is_err();
        let hr = XAsyncGetStatus(&mut b, false);
        if hr == E_PENDING {
            XAsyncCancel(&mut b);
        }
        assert_eq!((caught, hr, Arc::strong_count(&owner)), (false, E_FAIL, 1));
        assert_eq!(
            pending_status_on(
                &mut b,
                id,
                || Ok(|| S_OK),
                |f| {
                    tasks.push(f);
                    Ok(())
                }
            ),
            S_OK
        );
        tasks.pop().unwrap()();
        assert_eq!(XAsyncGetStatus(&mut b, false), S_OK);
    }
}
