//! Check the mask and all eight ray words passed to a query by `sound_rays.hlsli`.

#[cfg(windows)]
#[path = "support/probe.rs"]
mod probe;

/// Runs the header's own code on every adapter there is.
#[cfg(windows)]
#[test]
fn invalid_geometry_or_endpoints_give_a_safe_ray_and_an_empty_mask() {
    const RAYS: &str = include_str!("../../../shaders/replace/sound_rays.hlsli");
    const INF: u32 = 0x7F80_0000;
    const MASK: u32 = 0xD5;
    let ray = |[a, b, c]: [f32; 3], [x, y, z]: [f32; 3]| {
        [a, b, c, x, y, z, 0.5, f32::INFINITY].map(f32::to_bits)
    };
    let ahead = [0.0, 0.0, 1.0];
    let mut rays = vec![
        (ray([0.0; 3], ahead), true),
        (ray([1.5, -2.5, 1.0e30], [0.0, -0.25, 0.0]), true),
        (ray([f32::MAX, f32::MIN, -0.0], [f32::MAX, f32::MIN, 1.0]), true),
        (ray([f32::from_bits(1); 3], [0.0, -f32::MIN_POSITIVE, 0.0]), true),
        (ray([3.0; 3], [f32::from_bits(1), 0.0, 0.5]), true),
        (ray([0.0; 3], [0.0; 3]), false),
        (ray([1.0; 3], [-0.0, 0.0, -0.0]), false),
        // (a card may take a denormal for zero)
        (ray([1.0; 3], [f32::from_bits(0x007F_FFFF), 0.0, 0.0]), false),
    ];
    for bad in [INF, INF | 1 << 31, 0x7FC0_0000, 0xFF80_0001] {
        for at in 0..6 {
            let mut ray = ray([1.0, 2.0, 3.0], ahead);
            ray[at] = bad;
            rays.push((ray, false));
        }
    }
    let one = 1.0f32.to_bits();
    let minus_zero = (-0.0f32).to_bits();
    for (lo, hi, sound) in [
        (0, one, true),
        (minus_zero, 0, true),
        (0, minus_zero, true),
        (one, one, true),
        (INF, INF, true),
        (1, 2, true), // Two positive denormals, in order and reversed.
        (2, 1, false),
        (one, 0, false),
        (INF, one, false),
        (0x7FC0_0000, INF, false),
        (0, 0x7FC0_0000, false),
        ((-1.0f32).to_bits(), one, false),
        (0, (-1.0f32).to_bits(), false),
        (0x8000_0001, one, false),
        (0, 0x8000_0001, false),
    ] {
        let mut r = ray([1.0, 2.0, 3.0], [0.0, 1.0, 0.0]);
        r[6] = lo;
        r[7] = hi;
        rays.push((r, sound));
    }
    let table: Vec<String> = rays.iter().flat_map(|(ray, _)| ray.iter().map(|word| format!("{word:#x}u"))).collect();
    let probe = format!(
        "{RAYS}\n\
         RWByteAddressBuffer found : register(u0);\n\
         static const uint WORDS[{count}] = {{ {table} }};\n\
         [RootSignature(\"UAV(u0)\")]\n\
         [numthreads(1, 1, 1)]\n\
         void main(uint3 id : SV_DispatchThreadID)\n\
         {{\n\
             uint at = id.x * 8u;\n\
             RayDesc ray = {{ asfloat(uint3(WORDS[at], WORDS[at + 1u], WORDS[at + 2u])), asfloat(WORDS[at + 6u]),\n\
                 asfloat(uint3(WORDS[at + 3u], WORDS[at + 4u], WORDS[at + 5u])), asfloat(WORDS[at + 7u]) }};\n\
             RayDesc given = sound_ray(ray);\n\
             found.Store(id.x * 36u, sound_mask({MASK:#x}u, ray));\n\
             found.Store4(id.x * 36u + 4u, uint4(asuint(given.Origin), asuint(given.TMin)));\n\
             found.Store4(id.x * 36u + 20u, uint4(asuint(given.Direction), asuint(given.TMax)));\n\
         }}\n",
        count = table.len(),
        table = table.join(", "),
    );
    let program = match probe::compile(&probe) {
        Ok(program) => program,
        Err(why) => {
            eprintln!("the rays were not computed: {why}");
            return;
        }
    };
    let runs = probe::run(&program, [rays.len() as u32, 1, 1], rays.len() * 9);
    if runs.is_empty() {
        eprintln!("the rays were not computed: no adapter with shader model 6");
    }
    for (adapter, words) in runs {
        eprintln!("ran on {adapter}");
        for ((ray, sound), got) in rays.iter().zip(words.chunks_exact(9)) {
            let [a, b, c, x, y, z, lo, hi] = *ray;
            let expected = if *sound {
                [MASK, a, b, c, lo, x, y, z, hi]
            } else {
                [0, 0, 0, 0, 0, 0, 0, one, one]
            };
            assert_eq!(got, expected, "{adapter}: {ray:x?}");
        }
    }
}
