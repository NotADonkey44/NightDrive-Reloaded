//! The one-target variants of materials that the title creates only in play.
//!
//! For some objects the title creates, while the player moves about, a second
//! pipeline of a material it already has: the same programs and state as its
//! G-buffer pipeline, with a single colour target and 16-bit depth
//! ([`GraphicsState::one_target`]). It draws with it at once, and the draw
//! cannot be left out until the pipeline is made (`make::Pending::redrawn`):
//! the title may make it only once. The list of earlier runs
//! (`super::created`) has none this PC has not met yet, so the first of each
//! holds the frame for the driver's whole compile.
//!
//! Here are the materials known to get one, by their programs. The variant is
//! queued with the G-buffer pipeline it follows from, whether an earlier run's
//! list names that or the title creates it, and has the key of the title's own
//! creation, which then finds it made or its blob on disk.

const SWITCH: &str = "LARP_PLAY_VARIANTS";

fn enabled(value: Option<&std::ffi::OsStr>) -> bool {
    larp_core::switch::asked_in(SWITCH, value) == Some(true)
}

/// Prepare variants only when explicitly enabled at startup.
pub(super) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| enabled(std::env::var_os(SWITCH).as_deref()))
}

/// Whether the material with these mesh and pixel programs is known to get a
/// one-target variant.
pub(super) fn known(mesh: &str, pixel: &str) -> bool {
    MATERIALS.binary_search(&(mesh, pixel)).is_ok()
}

/// The hashes of the mesh and the pixel program of each such material, sorted.
const MATERIALS: [(&str, &str); 173] = [
    ("00b3e7e8b7d93213", "78f3f2fc53a69531"),
    ("016f74d66ac8fed1", "f360a7269852333d"),
    ("016f74d66ac8fed1", "f6e0e56b68d8677b"),
    ("0750cb2d975c7563", "085d374c5a795549"),
    ("0a2ea81ca59d6510", "19acd330dacc8f32"),
    ("0a2ea81ca59d6510", "4b3d2c8f7a15e7a1"),
    ("0d1c025b120f0769", "dcd6d91d30ab8d13"),
    ("0f73a9ae763e96e2", "ce1481325c93bb70"),
    ("1205b8f2c7f6b1ad", "0d28ae160c9e5a6b"),
    ("1205b8f2c7f6b1ad", "7333603e0e1b4e90"),
    ("1382c87722df533b", "4ad6ea7a75ec2098"),
    ("14c00e888b4df658", "53b1f64ee07ecce4"),
    ("14e17c42f9638565", "fe846ef9bfadeb16"),
    ("1558046bfbcd1de7", "f349dfc033869c1b"),
    ("18bbb989c875c8fb", "11f05e25425baf60"),
    ("18bbb989c875c8fb", "2af15279e972b948"),
    ("18f16ae5084303da", "526a21be548f8899"),
    ("1921f28ef78e3a4b", "80b3065a4477c8c4"),
    ("1a01749bed2fad4c", "3bdb791705ef14e0"),
    ("1a01749bed2fad4c", "687c4d958d918550"),
    ("1b30949f94e30370", "926d2e720e973857"),
    ("1c0f661c9c0eea75", "cc01756d33798cae"),
    ("1daf012c65746860", "b4abcb52d0cf84af"),
    ("1e0f5b008739cedd", "e9a5de89d65dbeee"),
    ("26d1667415d4754b", "8e9b3db8a3eeba51"),
    ("29f7805ffefc2e63", "19acd330dacc8f32"),
    ("29f7805ffefc2e63", "4b3d2c8f7a15e7a1"),
    ("2b9909d17b2f919a", "2fdaf6ae28f14b0a"),
    ("2c26a682290482d6", "8229e2108f3864ad"),
    ("2f05eacce89b6a09", "2b6531d3e639023d"),
    ("31758b99f0294ea5", "f528d8c6304e759a"),
    ("34589f566102e37f", "1c6d67035b7177df"),
    ("374cff5e94fee812", "81f23cdc52f59a69"),
    ("374cff5e94fee812", "a4a7ac3eaddd1db2"),
    ("38399c460697b9ae", "68cf7088c42fc83f"),
    ("3c067b199b10fea2", "0beff688f04f34d2"),
    ("3c067b199b10fea2", "3ec62ecabb36f1d2"),
    ("3e6992c064c72c10", "ee41ebc3eb3fbbdc"),
    ("41adad2e2f9b03e3", "81fcbc40de89555f"),
    ("43ba840d68b054b8", "94d7a40a9fc31a11"),
    ("480d53fc48107a50", "f41ec9d9437c021c"),
    ("49c2ee5f1a758bf0", "1156104edf8dc9a2"),
    ("49c2ee5f1a758bf0", "726bf0324e615ffd"),
    ("4d2ce6f4f8f149f5", "c22550963af9670d"),
    ("4ee6f065af29dd41", "b8b978cc56469d6d"),
    ("50b9f962f6621bf3", "044e34a58b0422c5"),
    ("51143b3b48a006c2", "5929399907657ce3"),
    ("51143b3b48a006c2", "5a85914b4dbf77fa"),
    ("524cbc49f36fa5d9", "0de5749d44e078b7"),
    ("52db39703ea0fef6", "7c18c77e40e164e4"),
    ("53a2a19cf91c6088", "2fd87e3bf6ca992f"),
    ("56651bed4bb4bc8a", "8b796bb872f4252a"),
    ("56651bed4bb4bc8a", "fef340f6a22ad59d"),
    ("589c9e10fe02e545", "9b6dd7541784a320"),
    ("58c98510770b776b", "9c55c65239257fc1"),
    ("59874b28fd64363d", "43e24028d4a1faef"),
    ("59874b28fd64363d", "ee78da6862364ddd"),
    ("5cde73a584c9955a", "3711fdad456538a1"),
    ("5d88282060fd5480", "b806d1ecb6d24394"),
    ("5db199c41c574f29", "5e12806f3a22b663"),
    ("5f25faf66b641443", "0f90bfe4212ff2db"),
    ("6247aa7ae70687a2", "3a1cd80df864ce0f"),
    ("632920c79f26d5cc", "34e0f5531559039d"),
    ("632920c79f26d5cc", "c762a22dcea57436"),
    ("65c49fd89ee17b93", "a781046295be83b0"),
    ("674e860f9713b8ce", "3b8e20bfbc47af72"),
    ("674e860f9713b8ce", "74d016634e50b80e"),
    ("674e860f9713b8ce", "fb93cb23cbe58dc0"),
    ("6937838f6f0a9992", "2deec721a63fe8a5"),
    ("6b57e37fe499c6e7", "573d1857e903fab5"),
    ("6b57e37fe499c6e7", "89afedb5b7720e76"),
    ("7298df24c5c0dbf2", "afa866970eed9147"),
    ("72da0ba1efaec1e0", "52f3df4aa5649b6a"),
    ("72da0ba1efaec1e0", "f337b57e3bff37d6"),
    ("74a70fe506cab1ae", "899ef7a2932ae6c1"),
    ("771028e121d8a760", "57a27c5e2e1d62a9"),
    ("792314eae4f7da77", "7bdefdfde461f6e3"),
    ("7f7b42a21c8e68e3", "b5640b1075483a54"),
    ("80e6426bcce9ceb7", "6d609ecfb830511f"),
    ("80e6426bcce9ceb7", "9d790882d65f0ae3"),
    ("82585ef9bcdc4f9f", "794198ca2f7c9b67"),
    ("8321022826281144", "106309d6e6137dea"),
    ("8321022826281144", "659fd97066bea4fc"),
    ("84f26a52a0d16172", "d2e683031b764939"),
    ("85013db0b09c878b", "94e880a177676f65"),
    ("857b2e13c9cc107f", "63051e97862e7dad"),
    ("867e520305f703b2", "166fb96b4a4584e0"),
    ("867e520305f703b2", "8866d7d19733564c"),
    ("86b7d1912899c047", "076da542c20f01b2"),
    ("8973627490ffe1a2", "4f98bfae2e053df9"),
    ("8b6e01dc55f41a1e", "899ef7a2932ae6c1"),
    ("8c9e590d8d514087", "840649efa58306aa"),
    ("903776ba469c8bac", "47ec43235084505f"),
    ("91976f0707015815", "06299eb2cb91ad6f"),
    ("91976f0707015815", "bf50707c694a526d"),
    ("95a280f62e6feedf", "3225bca27ebe64b1"),
    ("95a280f62e6feedf", "7c2d9eb8721c4c92"),
    ("99daf52a34e3b6a4", "345dcf8882797846"),
    ("99daf52a34e3b6a4", "4479187af47f2660"),
    ("9b89a04aa5437ac8", "7778fb128a65511e"),
    ("9b89a04aa5437ac8", "ec1d5acb36d37899"),
    ("9bfc2a16c35cb95b", "6590393ed93ff071"),
    ("9bfc2a16c35cb95b", "8a5351822b1a4929"),
    ("9c27a1ca41694809", "094de5eb1c3e43d7"),
    ("9c6c7fb345f39611", "9485e1e1c66a3180"),
    ("9d63a41375b82d3e", "63051e97862e7dad"),
    ("9e3584abcc819e6c", "b8df138593588098"),
    ("9e94ec8b69d6bb17", "39a2cdb0992f7934"),
    ("a108118d1cfe4b92", "2ceba7104a4e9416"),
    ("a5a65da1ad3cd81a", "e819d0b31c213166"),
    ("a62abba7a1c35478", "012a82c089afd62f"),
    ("a62abba7a1c35478", "99bdcd7c5640452d"),
    ("a657e35ddede6595", "9eff33adf8b88610"),
    ("a657e35ddede6595", "d1991e2e80101115"),
    ("a83dc955b7fba106", "094de5eb1c3e43d7"),
    ("ace111b7a57cb990", "61221a3ae1846396"),
    ("adb3ace598f95ee2", "84fa3f0e36ec63f4"),
    ("afa8b72f7a6e0236", "5929399907657ce3"),
    ("afa8b72f7a6e0236", "5a85914b4dbf77fa"),
    ("b68376181e9c8b2f", "b3d05023ed08e15e"),
    ("b68376181e9c8b2f", "d20282109da0cc14"),
    ("b72318ff95f361f0", "77dcd54f0a46e795"),
    ("b72318ff95f361f0", "cb14f065db6079f4"),
    ("b7a81f5b96f4ca93", "43e24028d4a1faef"),
    ("b7a81f5b96f4ca93", "ee78da6862364ddd"),
    ("b864f6951c786447", "d7fb3291039cffc2"),
    ("b864f6951c786447", "e6194b7e8d9c145c"),
    ("ba9865c71b8d1947", "a6e15c9b7799fbf5"),
    ("bad29c92addfa881", "26319e68357cef57"),
    ("becfcc211fd69bf5", "448f71c4f5dad041"),
    ("becfcc211fd69bf5", "c94e46c508a7e931"),
    ("c0f0db84d228f441", "78024f1b6bbce527"),
    ("c3a897cfaa4e7133", "a4432687861021de"),
    ("c3ba22ec6fc5dd4a", "2ceba7104a4e9416"),
    ("c3ba22ec6fc5dd4a", "ac0d65016e7d9341"),
    ("c3ba22ec6fc5dd4a", "f23ac5187c49056a"),
    ("c881e543ae1cb529", "e68b2e2f2fdebf24"),
    ("c962201cddbdd7dd", "57a27c5e2e1d62a9"),
    ("c962201cddbdd7dd", "e5e9af2bbd2c006a"),
    ("cac603776ac95242", "aa94c88d8b9b6ae6"),
    ("ce8400955101d3bd", "e9a5de89d65dbeee"),
    ("cf43bdbfc75c9296", "573d1857e903fab5"),
    ("cf43bdbfc75c9296", "89afedb5b7720e76"),
    ("d0f02b478ff356e8", "8429a5ab281af82a"),
    ("db4835a364449a45", "09eb0a73df63b87d"),
    ("db4835a364449a45", "c10e7d95d8266d2a"),
    ("dbbc6ccc56963935", "3b8e20bfbc47af72"),
    ("dbbc6ccc56963935", "74d016634e50b80e"),
    ("dbbc6ccc56963935", "fb93cb23cbe58dc0"),
    ("e4f180d70ad84a74", "a686a374bbf863c1"),
    ("e4f180d70ad84a74", "b3e18290c534283d"),
    ("e59d263ea2af2987", "c100f3c699648196"),
    ("e6f2cb056a30d9ce", "d7fb3291039cffc2"),
    ("e6f2cb056a30d9ce", "e6194b7e8d9c145c"),
    ("e70dcdec3cdcb398", "894d832d4a9911d7"),
    ("e831c973bd335f0d", "5862598309ecead4"),
    ("e831c973bd335f0d", "c421da89dcdc9cf2"),
    ("ea2eadde55090b27", "3711fdad456538a1"),
    ("ea2eadde55090b27", "86a98443a0ccf6cc"),
    ("ea2f944e3742721c", "085d374c5a795549"),
    ("ea3c4866d511f59b", "9dcda1bc6480b5bc"),
    ("ecfe2f8317bda619", "dcd6d91d30ab8d13"),
    ("ecfe2f8317bda619", "eb073fabcb49e7b3"),
    ("eece02c80dfba6a1", "17147b9ff2b40bcf"),
    ("f1b5cf2ca8935bc7", "5ab3a670d8e65f7f"),
    ("f379083773592727", "1f11ab4047287fcf"),
    ("f46f46aac4e16157", "407b96a376ce4acb"),
    ("fb5e4cf7091f9525", "2acfe7729b8916c1"),
    ("fd08d25a8c755b78", "11f05e25425baf60"),
    ("fd08d25a8c755b78", "2af15279e972b948"),
    ("fe660f2d6d57de76", "b0e293b1b8fa5a77"),
    ("fee790e86903ba4b", "35b805a042cf5b81"),
    ("ffe3c80334de0d3f", "e78420aa96677632"),
];

#[cfg(test)]
mod tests {
    use super::{MATERIALS, known};

    #[test]
    fn play_variants_require_an_explicit_opt_in() {
        use std::ffi::OsStr;
        assert!(!super::enabled(None));
        for value in ["", "0", "off", "invalid"] {
            assert!(!super::enabled(Some(OsStr::new(value))));
        }
        assert!(super::enabled(Some(OsStr::new("1"))));
        assert!(super::enabled(Some(OsStr::new(" On "))));
    }

    #[test]
    fn the_materials_are_sorted_and_each_is_found_by_both_programs() {
        assert!(MATERIALS.is_sorted_by(|a, b| a < b), "binary search needs a sorted list without repeats");
        for (mesh, pixel) in MATERIALS {
            for hash in [mesh, pixel] {
                assert!(
                    hash.len() == 16 && hash.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')),
                    "{hash} is not a program's hash"
                );
            }
            assert!(known(mesh, pixel));
            assert!(!known(pixel, mesh), "{mesh} {pixel} the other way round");
            assert!(!known(mesh, "0000000000000000"), "{mesh} with another pixel program");
        }
    }
}
