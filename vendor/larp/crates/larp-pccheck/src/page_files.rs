//! Whether the page files leave a run enough memory to commit.

use crate::commit::{PAGE_FILE_DRIVE_RESERVE, PageFile, SystemCommit, usable_growth};

/// What a run of the title commits, with a margin, in MiB: less commit free
/// than this at the start, counting the page files' growth, and the run can
/// reach the commit limit, where committing fails and the run ends. larp's
/// own commit measured 20.7 to 23.0 GiB in steady play on both the Series S
/// and Series X profiles, and cutscenes and streaming add 1 to 3 GiB for a
/// while on top: 24 GiB clears the steady figure, so a warning names a real
/// risk, without claiming that a run above it never reaches the limit.
pub const RUN_COMMIT_MIB: u64 = 24 << 10;

/// The least that a run was measured to commit, in MiB, rounded down (see
/// [`RUN_COMMIT_MIB`]): with less than this left, not even such a run fits.
pub const RUN_COMMIT_LEAST_MIB: u64 = 20 << 10;

/// Free space a page-file drive keeps, in MiB: the reserve larp leaves on
/// each drive holding a growable page file, so page file growth into it is
/// not counted, and a drive with less is warned of.
pub const DISK_RESERVE_MIB: u64 = PAGE_FILE_DRIVE_RESERVE >> 20;

/// A drive holding a page file Windows may still grow, with less than
/// [`DISK_RESERVE_MIB`] free.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LowDisk {
    /// Its letter, upper-case ASCII.
    pub drive: u8,
    /// What is free on it.
    pub free_mib: u64,
}

/// The commit at the start, when it leaves a run too little.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommitTight {
    /// Committed by every process together.
    pub used_mib: u64,
    /// The commit limit now.
    pub limit_mib: u64,
    /// The limit and the page files' usable growth, less what is in use.
    pub free_mib: u64,
    /// What is missing to [`RUN_COMMIT_MIB`], in whole GiB rounded up.
    pub short_gib: u64,
}

/// What [`page_file_advice`] found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PageFileAdvice {
    /// A drive too full for its page file to grow.
    pub low_disk: Option<LowDisk>,
    /// Too little commit for a run.
    pub tight: Option<CommitTight>,
    /// When [`Self::tight`] is set, the drive whose free space caps page-file growth
    /// (either via [`Self::low_disk`] or by capping usable growth below the file's
    /// configured maximum), so the fix points to freeing space there.
    pub disk_fix: Option<u8>,
}

/// The first drive whose free space past
/// [`PAGE_FILE_DRIVE_RESERVE`] caps its growable page files
/// below what their configured maximum allows.
fn disk_capped_drive(
    files: &[PageFile],
    free_for: &mut impl FnMut(u8) -> Option<u64>,
) -> Option<u8> {
    let mut per_drive: Vec<(u8, u64)> = Vec::new();
    for file in files {
        let Some(drive) = file.drive else { continue };
        let grows = file.most.saturating_sub(file.size);
        match per_drive.iter_mut().find(|d| d.0 == drive) {
            Some(d) => d.1 = d.1.saturating_add(grows),
            None => per_drive.push((drive, grows)),
        }
    }
    for (drive, grows) in per_drive {
        if grows == 0 {
            continue;
        }
        if free_for(drive).is_some_and(|free| {
            free.saturating_sub(PAGE_FILE_DRIVE_RESERVE) < grows
        }) {
            return Some(drive);
        }
    }
    None
}

/// The page files' drives and the commit, from what the system said: its `commit`, its page
/// `files` (`None`: not read), the system drive's letter and each drive's
/// free space (`free_for`, in bytes; `None`: unknown, never warned of).
///
/// A drive is warned of when a page file on it can still grow; without the
/// page files, the system drive, where Windows puts a page file it manages.
/// The commit is warned of only with the page files read: without their
/// growth a system-managed page file that grows on demand would be.
pub fn page_file_advice(
    commit: Option<SystemCommit>,
    files: Option<&[PageFile]>,
    system_drive: Option<u8>,
    mut free_for: impl FnMut(u8) -> Option<u64>,
) -> PageFileAdvice {
    let mut low_disk_on = |drive: u8| {
        let free_mib = free_for(drive)? >> 20;
        (free_mib < DISK_RESERVE_MIB).then_some(LowDisk { drive, free_mib })
    };
    let low_disk = match files {
        // A page file at its maximum (a fixed size) asks no growth of its drive.
        Some(files) => files
            .iter()
            .filter(|f| f.most > f.size)
            .find_map(|f| low_disk_on(f.drive?)),
        None => system_drive.and_then(low_disk_on),
    };
    let tight = match (commit, files) {
        (Some(commit), Some(files)) => {
            let growth = usable_growth(
                files,
                &mut free_for,
                PAGE_FILE_DRIVE_RESERVE,
            );
            commit_headroom_warning(commit, growth)
        }
        _ => None,
    };
    let disk_fix = if tight.is_some() {
        low_disk
            .map(|low| low.drive)
            .or_else(|| files.and_then(|files| disk_capped_drive(files, &mut free_for)))
    } else {
        None
    };
    PageFileAdvice { low_disk, tight, disk_fix }
}

/// What a run could still commit, in MiB: the limit and the page files' usable
/// growth, less what is in use. `free_for` as in [`page_file_advice`].
pub fn commit_room_mib(
    commit: SystemCommit,
    files: &[PageFile],
    free_for: impl FnMut(u8) -> Option<u64>,
) -> u64 {
    let growth = usable_growth(files, free_for, PAGE_FILE_DRIVE_RESERVE);
    room_mib(commit, growth)
}

fn room_mib(commit: SystemCommit, growth: u64) -> u64 {
    commit
        .limit
        .saturating_add(growth)
        .saturating_sub(commit.used)
        >> 20
}

/// The commit at the start when what is free, counting `growth` bytes of
/// page file growth, is less than a run commits ([`RUN_COMMIT_MIB`]).
fn commit_headroom_warning(commit: SystemCommit, growth: u64) -> Option<CommitTight> {
    let free_mib = room_mib(commit, growth);
    (free_mib < RUN_COMMIT_MIB).then(|| CommitTight {
        used_mib: commit.used >> 20,
        limit_mib: commit.limit >> 20,
        free_mib,
        short_gib: (RUN_COMMIT_MIB - free_mib).div_ceil(1 << 10),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;
    const GIB: u64 = 1 << 30;

    fn commit(used_mib: u64, limit_mib: u64) -> SystemCommit {
        SystemCommit {
            used: used_mib * MIB,
            limit: limit_mib * MIB,
        }
    }

    fn file(drive: u8, size: u64, most: u64) -> PageFile {
        PageFile {
            drive: Some(drive),
            size,
            most,
        }
    }

    /// Both checks with `free` as each drive's free space; a drive not
    /// listed is unknown.
    fn advice(
        commit: Option<SystemCommit>,
        files: Option<&[PageFile]>,
        system_drive: Option<u8>,
        free: &[(u8, u64)],
    ) -> PageFileAdvice {
        page_file_advice(commit, files, system_drive, |drive| {
            free.iter().find(|f| f.0 == drive).map(|f| f.1)
        })
    }

    #[test]
    fn a_full_system_drive_and_a_tight_limit_are_both_warned_of() {
        // 16 GB of memory, a system-managed page file on a full C:, a
        // 31,656 MiB limit with 9,200 MiB in use: 22,456 MiB free and no
        // usable growth, 2,120 MiB short of 24 GiB.
        let files = [file(b'C', 16 * GIB, 48 * GIB)];
        let got = advice(
            Some(commit(9_200, 31_656)),
            Some(&files),
            Some(b'C'),
            &[(b'C', 0)],
        );
        assert_eq!(
            got.low_disk,
            Some(LowDisk {
                drive: b'C',
                free_mib: 0
            })
        );
        assert_eq!(
            got.tight,
            Some(CommitTight {
                used_mib: 9_200,
                limit_mib: 31_656,
                free_mib: 22_456,
                short_gib: 3
            })
        );
        assert_eq!(got.disk_fix, Some(b'C'));
    }

    #[test]
    fn a_system_managed_page_file_with_room_to_grow_is_not_warned_of() {
        // 16 GB of memory, the page file small now (a 20 GiB limit) but
        // able to grow 28 GiB on a drive with 100 GiB free: 14 + 28 = 42 GiB.
        let files = [file(b'C', 4 * GIB, 32 * GIB)];
        let got = advice(
            Some(commit(6 << 10, 20 << 10)),
            Some(&files),
            Some(b'C'),
            &[(b'C', 100 * GIB)],
        );
        assert_eq!(got, PageFileAdvice::default());
    }

    #[test]
    fn a_small_fixed_page_file_is_warned_of_on_a_drive_with_room() {
        // A fixed 8 GB page file on 16 GB: a 24 GiB limit, 8 GiB in use,
        // no growth: 16 GiB free, 8 GiB short. The drive is not the cause.
        let files = [file(b'C', 8 * GIB, 8 * GIB)];
        let got = advice(
            Some(commit(8 << 10, 24 << 10)),
            Some(&files),
            Some(b'C'),
            &[(b'C', 100 * GIB)],
        );
        assert_eq!(got.low_disk, None);
        assert_eq!(got.disk_fix, None);
        assert_eq!(
            got.tight.map(|t| (t.free_mib, t.short_gib)),
            Some((16 << 10, 8))
        );
    }

    #[test]
    fn disk_limited_growth_above_reserve_points_to_freeing_space_on_that_drive() {
        // Limit 20 GiB, used 8 GiB, system-managed 4 -> 32 GiB on C: with 4 GiB
        // free: above the 2 GiB drive warning, so low_disk is None, yet disk
        // space caps usable growth to 2 GiB (14 GiB headroom < 24 GiB).
        let files = [file(b'C', 4 * GIB, 32 * GIB)];
        let got = advice(
            Some(commit(8 << 10, 20 << 10)),
            Some(&files),
            Some(b'C'),
            &[(b'C', 4 * GIB)],
        );
        assert_eq!(got.low_disk, None);
        assert_eq!(
            got.tight,
            Some(CommitTight {
                used_mib: 8 << 10,
                limit_mib: 20 << 10,
                free_mib: 14 << 10,
                short_gib: 10
            })
        );
        assert_eq!(got.disk_fix, Some(b'C'));

        // It could grow by 3 GiB, and 4 GiB are free, but 2 GiB of those stay free.
        let within_the_reserve = [file(b'C', 4 * GIB, 7 * GIB)];
        let reserved = advice(
            Some(commit(8 << 10, 20 << 10)),
            Some(&within_the_reserve),
            Some(b'C'),
            &[(b'C', 4 * GIB)],
        );
        assert_eq!(reserved.tight.map(|t| t.free_mib), Some(14 << 10));
        assert_eq!(reserved.disk_fix, Some(b'C'));

        // Control: a growable page file whose own maximum (not disk free space)
        // limits headroom points to page-file size instead.
        let small_max = [file(b'C', 4 * GIB, 6 * GIB)];
        let size_limited = advice(
            Some(commit(8 << 10, 20 << 10)),
            Some(&small_max),
            Some(b'C'),
            &[(b'C', 50 * GIB)],
        );
        assert_eq!(size_limited.low_disk, None);
        assert_eq!(size_limited.disk_fix, None);
        assert_eq!(
            size_limited.tight.map(|t| (t.free_mib, t.short_gib)),
            Some((14 << 10, 10))
        );
    }

    #[test]
    fn a_32_gb_pc_with_a_large_limit_is_not_warned_of() {
        // 48,453 - 18,700 = 29,753 MiB free without any growth.
        let files = [file(b'C', 16 * GIB, 16 * GIB)];
        let got = advice(
            Some(commit(18_700, 48_453)),
            Some(&files),
            Some(b'C'),
            &[(b'C', 200 * GIB)],
        );
        assert_eq!(got, PageFileAdvice::default());
    }

    #[test]
    fn the_commit_warning_starts_one_mib_below_what_a_run_needs() {
        assert_eq!(commit_headroom_warning(commit(0, 24 << 10), 0), None);
        assert_eq!(
            commit_headroom_warning(commit(1, 24 << 10), 0).map(|t| (t.free_mib, t.short_gib)),
            Some(((24 << 10) - 1, 1))
        );
        // Growth counts as free commit.
        assert_eq!(commit_headroom_warning(commit(1, 24 << 10), MIB), None);
        // More in use than the limit (the limit read a moment later) is none free.
        assert_eq!(
            commit_headroom_warning(commit(40 << 10, 30 << 10), 0)
                .map(|t| (t.free_mib, t.short_gib)),
            Some((0, 24))
        );
        assert_eq!(
            commit_headroom_warning(
                SystemCommit {
                    used: 0,
                    limit: u64::MAX
                },
                u64::MAX
            ),
            None
        );
    }

    #[test]
    fn the_drive_warning_starts_below_two_gib_and_only_where_a_file_can_grow() {
        let grows = [file(b'C', GIB, 2 * GIB)];
        let low = |free: u64| advice(None, Some(&grows), None, &[(b'C', free)]).low_disk;
        assert_eq!(low(2 * GIB), None);
        assert_eq!(
            low(2 * GIB - 1),
            Some(LowDisk {
                drive: b'C',
                free_mib: (2 << 10) - 1
            })
        );
        // A full drive whose page file is at its maximum is not asked to grow it.
        let fixed = [file(b'D', GIB, GIB)];
        assert_eq!(
            advice(None, Some(&fixed), None, &[(b'D', 0)]).low_disk,
            None
        );
        // The fixed file's full drive is passed over for the one that must grow.
        let files = [
            file(b'D', GIB, GIB),
            file(b'E', GIB, 5 * GIB),
            file(b'C', GIB, 9 * GIB),
        ];
        let free = [(b'D', 0), (b'E', GIB), (b'C', 50 * GIB)];
        assert_eq!(
            advice(None, Some(&files), None, &free).low_disk,
            Some(LowDisk {
                drive: b'E',
                free_mib: 1 << 10
            })
        );
        // No page file, a growable one without a drive letter, or a drive
        // whose free space is unknown: nothing to warn of.
        assert_eq!(
            advice(None, Some(&[]), Some(b'C'), &[(b'C', 0)]).low_disk,
            None
        );
        let unnamed = [PageFile {
            drive: None,
            size: GIB,
            most: 4 * GIB,
        }];
        assert_eq!(advice(None, Some(&unnamed), None, &[]).low_disk, None);
        assert_eq!(advice(None, Some(&grows), None, &[]).low_disk, None);
    }

    #[test]
    fn without_the_page_files_the_system_drive_is_checked_and_the_commit_is_not() {
        // Page files unread: the system drive alone decides the drive warning,
        // and even a tight commit is not warned of (its growth is unknown).
        let got = advice(
            Some(commit(9_200, 16 << 10)),
            None,
            Some(b'C'),
            &[(b'C', GIB)],
        );
        assert_eq!(
            got.low_disk,
            Some(LowDisk {
                drive: b'C',
                free_mib: 1 << 10
            })
        );
        assert_eq!(got.tight, None);
        assert_eq!(
            advice(None, None, Some(b'C'), &[(b'C', 100 * GIB)]),
            PageFileAdvice::default()
        );
        assert_eq!(
            advice(None, None, None, &[(b'C', 0)]),
            PageFileAdvice::default()
        );
        // Page files read but the commit not: no commit warning either.
        let files = [file(b'C', 8 * GIB, 8 * GIB)];
        assert_eq!(
            advice(None, Some(&files), Some(b'C'), &[(b'C', 100 * GIB)]),
            PageFileAdvice::default()
        );
    }

    #[test]
    fn growth_counts_per_drive_and_keeps_two_gib_free_on_each() {
        // C: may grow 28 GiB but has 7 GiB free: 5 GiB usable past the 2 GiB
        // reserve. D: may grow 2 GiB with 100 GiB free: all of it. E: full
        // (1 GiB < 2 GiB), F: fixed. 7 GiB of growth on a 20 GiB limit with
        // 4 GiB in use: 23 GiB free, 1 short.
        let files = [
            file(b'C', 4 * GIB, 32 * GIB),
            file(b'D', GIB, 3 * GIB),
            file(b'E', GIB, 9 * GIB),
            file(b'F', 8 * GIB, 8 * GIB),
        ];
        let free = [
            (b'C', 7 * GIB),
            (b'D', 100 * GIB),
            (b'E', GIB),
            (b'F', 500 * GIB),
        ];
        let got = advice(
            Some(commit(4 << 10, 20 << 10)),
            Some(&files),
            Some(b'C'),
            &free,
        );
        assert_eq!(
            got.low_disk,
            Some(LowDisk {
                drive: b'E',
                free_mib: 1 << 10
            })
        );
        assert_eq!(
            got.tight.map(|t| (t.free_mib, t.short_gib)),
            Some((23 << 10, 1))
        );
    }

    #[test]
    fn the_reserve_is_larps_page_file_drive_reserve_and_a_run_needs_24_gib() {
        assert_eq!(super::DISK_RESERVE_MIB, 2 << 10);
        assert_eq!(super::RUN_COMMIT_MIB >> 10, 24);
    }
    #[test]
    fn the_room_for_a_run_is_what_the_warning_weighs() {
        // 20 GiB limit, 8 in use, 28 GiB of growth of which 4 GiB free less
        // the 2 GiB reserve count: 14 GiB.
        let files = [file(b'C', 4 * GIB, 32 * GIB)];
        let room = commit_room_mib(commit(8 << 10, 20 << 10), &files, |d| {
            (d == b'C').then_some(4 * GIB)
        });
        assert_eq!(room, 14 << 10);
        // The same PC with a drive nobody could read: only what is there now.
        assert_eq!(
            commit_room_mib(commit(8 << 10, 20 << 10), &files, |_| None),
            12 << 10
        );
        // The least a run was measured to take lies below what is asked for.
        const { assert!(RUN_COMMIT_LEAST_MIB < RUN_COMMIT_MIB) };
    }
}
