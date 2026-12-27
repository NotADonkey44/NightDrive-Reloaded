// The entries of `by_hash::LIFTED_LIMITS`: data only, read by the code there (which says what
// an entry means); not part of the translator's identity (`crate::sources`): each
// program's cache key takes what applies to it (`crate::emit::rules_for`).
&[
    // CS_RTConstantCostShadowsTileClassificationNormalCones: which lights with a shadow are
    // traced in a 16 x 16-pixel tile, and with how many rays. It has room for the weights of 16
    // lights (the halves of v23 to v30) and leaves out every further one at 0x255c. Nothing
    // writes those lights' entries of the shadow mask's table then: they keep the clear value,
    // 0xffff_ffff, which the lighting (48e74d16cbfa45e3, 0x1c54) takes for a block of the mask
    // far outside its texture, and reads 0 there, all in shadow. On a night road with many
    // headlights that is a dark box of 16 pixels, wherever a tile has more than 16.
    //
    // A light past the sixteenth is traced as the dimmest ones are, one ray in eight pixels: it
    // is under 0.75 (0x2714), 0.25 (0x2720) and 0.5 (0x2734) of the tile's light, over the two
    // bounds for no ray (0x2754, 0x275c), and not one that matters by itself (0x2764).
    (
        0x2620_6188_6907_2a85,
        LiftedLimit {
            limit: 0x255c,
            over: &[
                (0x2714, true),
                (0x2720, true),
                (0x2734, true),
                (0x2754, false),
                (0x275c, false),
                (0x2764, false),
            ],
        },
    ),
]
