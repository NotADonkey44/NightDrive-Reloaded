// The entries of `by_hash::LAMP_SHADOW_FENCE`: data only, read by the code there.
//
// The programs that draw the lamps' shadows from their maps by tiles of 4 x 8 pixels. One lane
// takes a place in the shadows' atlas for its tile and leaves the place in group memory for the
// others, behind a branch it alone enters; every lane reads it where the branch ends, with no
// `s_barrier` between the two.
&[
    // CS_GenerateShadowMasks_Checkerboard_NoHair (5cf00dc39042edaf)
    (35712, 0xb6e6_48d7_6401_6f9a),
    // CS_GenerateShadowMasks_Checkerboard (208e39fafbdf639d)
    (35648, 0x12d7_c9c6_f710_dfbd),
    // CS_GenerateShadowMasks_RaytracedCheckerboard (b53dd5baea7ac7da)
    (35264, 0x2dd6_71a2_93de_3418),
    (33280, 0x75fa_1cca_ffc1_71fd),
    // a writer of the ray-traced shadows' atlas (e6ac855a4cddb16d, `shadow_atlas.rs`)
    (32896, 0x342a_9848_c7dc_1377),
]
