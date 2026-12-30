//! Build-specific addresses and transition rules for the title's script modifiers.
//! These RVAs match the known 1.0.2.1 image; callers must verify the build hash
//! and every instruction signature before installing the hooks.

/// RVA of the title's script-modifier set function.
pub const SET: usize = 0x3c23680;
/// RVA of the title's script-modifier clear function.
pub const CLEAR: usize = 0x3c35f40;
/// RVA of the modifier-table lookup function.
pub const LOOKUP: usize = 0x682040;
/// RVA of the function that requests exposure adaptation over a frame count.
pub const EXPOSURE_REQUEST: usize = 0x5b7d8f0;

/// RVA of the modifier table.
pub const MODIFIER_TABLE: usize = 0xab468c0;
/// RVA of the active modifier index.
pub const MODIFIER_INDEX: usize = 0xab4bb04;
/// RVA of the secondary modifier index.
pub const MODIFIER_SECONDARY: usize = 0xab4bb0c;
/// RVA of the modifier transition flag.
pub const MODIFIER_TRANSITION: usize = 0xab4bb18;

/// Hash of the phone's exposure modifier.
pub const PHONE: u32 = 0x89fc4a95;
/// Value used by the title when no modifier is active.
pub const UNSET: i32 = -1;
/// Number of frames the title's original modifier transition resets exposure for.
pub const RESET_FRAMES: u32 = 3;

const SET_ENTRY: &[u8] = &[
    0x48, 0x83, 0xec, 0x28, 0x89, 0xca, 0x48, 0x8d, 0x0d, 0x33, 0x32, 0xf2, 0x06, 0xe8, 0xae, 0xe9,
    0xa5, 0xfc, 0x89, 0x05, 0x6c, 0x84, 0xf2, 0x06, 0xc7, 0x05, 0x6a, 0x84, 0xf2, 0x06, 0xff, 0xff,
    0xff, 0xff, 0xb9, 0x03, 0x00, 0x00, 0x00, 0x48, 0x83, 0xc4, 0x28, 0xe9, 0x40, 0xa2, 0xf5, 0x01,
];
const CLEAR_ENTRY: &[u8] = &[
    0x48, 0xb8, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x80, 0x3f, 0xb9, 0x03, 0x00, 0x00, 0x00, 0x48,
    0x89, 0x05, 0xae, 0x5b, 0xf1, 0x06, 0xc7, 0x05, 0xac, 0x5b, 0xf1, 0x06, 0xff, 0xff, 0xff, 0xff,
    0xc6, 0x05, 0xb1, 0x5b, 0xf1, 0x06, 0x00, 0xe9, 0x84, 0x79, 0xf4, 0x01,
];

/// The verified prologue replaced at the modifier-set entry.
pub const SET_HEAD: [u8; 6] = [0x48, 0x83, 0xec, 0x28, 0x89, 0xca];
/// The verified prologue replaced at the modifier-clear entry.
pub const CLEAR_HEAD: [u8; 10] = [0x48, 0xb8, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x80, 0x3f];

const SIGNATURES: [(usize, &[u8]); 4] = [
    (SET, SET_ENTRY),
    (CLEAR, CLEAR_ENTRY),
    (
        LOOKUP,
        &[
            0x56, 0x48, 0x83, 0xec, 0x20, 0x48, 0x89, 0xce, 0xe8, 0xd3, 0x2c, 0xe1, 0xff,
        ],
    ),
    (
        EXPOSURE_REQUEST,
        &[0x89, 0x0d, 0x0a, 0xbf, 0xad, 0x01, 0xc3],
    ),
];

/// Returns the first RVA whose bytes do not match the known title build.
pub fn signature_mismatch(mut matches: impl FnMut(usize, &[u8]) -> bool) -> Option<usize> {
    SIGNATURES
        .into_iter()
        .find_map(|(rva, bytes)| (!matches(rva, bytes)).then_some(rva))
}

/// Whether a mapped image contains a representable RVA range of the requested size.
pub fn image_range_valid(base: usize, rva: usize, len: usize, image_size: usize) -> bool {
    if base == 0 || len == 0 {
        return false;
    }
    let Some(end) = rva.checked_add(len) else {
        return false;
    };
    end <= image_size && base.checked_add(rva).is_some() && base.checked_add(end).is_some()
}

/// Whether setting a modifier should retain the title's original exposure reset.
pub fn request_on_set(hash: u32, selected: i32) -> Option<u32> {
    (hash != PHONE || selected == UNSET).then_some(RESET_FRAMES)
}

/// Whether clearing a modifier should retain the title's original exposure reset.
pub fn request_on_clear(selected: i32, phone_index: impl FnOnce() -> i32) -> Option<u32> {
    (selected == UNSET || selected != phone_index()).then_some(RESET_FRAMES)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_changed_instructions_at_each_checked_site() {
        let mut image = SIGNATURES.map(|(rva, bytes)| (rva, bytes.to_vec()));
        let check = |image: &[(usize, Vec<u8>)]| {
            signature_mismatch(|rva, expected| {
                image
                    .iter()
                    .any(|(address, bytes)| *address == rva && bytes == expected)
            })
        };
        assert_eq!(check(&image), None);
        for i in 0..image.len() {
            let byte = image[i].1.len() - 1;
            image[i].1[byte] ^= 1;
            assert_eq!(check(&image), Some(image[i].0));
            image[i].1[byte] ^= 1;
        }
    }

    #[test]
    fn image_ranges_reject_bounds_and_address_overflow() {
        assert!(image_range_valid(0x1000, 0x20, 0x10, 0x100));
        assert!(!image_range_valid(0, 0x20, 0x10, 0x100));
        assert!(!image_range_valid(0x1000, 0x20, 0, 0x100));
        assert!(!image_range_valid(0x1000, 0xF8, 0x10, 0x100));
        assert!(!image_range_valid(0x1000, usize::MAX - 1, 4, usize::MAX));
        assert!(!image_range_valid(usize::MAX - 3, 0x10, 4, 0x100));
        assert!(!image_range_valid(usize::MAX - 0x10, 8, 16, 0x100));
    }

    #[test]
    fn opening_and_closing_the_phone_leave_adaptation_alone() {
        let phone_index = 42;
        for counter in 0..=RESET_FRAMES {
            let after_open = request_on_set(PHONE, phone_index).unwrap_or(counter);
            let after_close = request_on_clear(phone_index, || phone_index).unwrap_or(after_open);
            assert_eq!(after_open, counter);
            assert_eq!(after_close, counter);
        }
    }

    #[test]
    fn unrelated_and_unresolved_modifiers_keep_the_original_request() {
        assert_eq!(request_on_set(1, 42), Some(RESET_FRAMES));
        assert_eq!(request_on_set(PHONE, UNSET), Some(RESET_FRAMES));
        assert_eq!(request_on_clear(2, || 42), Some(RESET_FRAMES));
        assert_eq!(request_on_clear(2, || UNSET), Some(RESET_FRAMES));
        assert_eq!(
            request_on_clear(UNSET, || panic!("there is no active modifier")),
            Some(RESET_FRAMES)
        );
    }
}
