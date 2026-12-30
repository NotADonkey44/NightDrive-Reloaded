// The entries of `by_hash::SUMMED_ADDS`: data only, read by the code there (which says what
// an entry means); not part of the translator's identity (`crate::sources`): each
// program's cache key takes what applies to it (`crate::emit::rules_for`).
&[
    // CS_ScreenProbes_EvaluateRayRequests_RayBinning. Every thread that keeps its ray adds 1 to
    // the counter of the ray's bin: eight directions for each block of screen probes, and the
    // threads of a group are one probe's, so the lanes of a wave share at most eight dwords.
    // Every thread whose ray hit adds the speed of what it hit to one dword of its probe. The
    // program takes neither add's old value.
    0xcb6a_dcc6_da26_13ff,
]
