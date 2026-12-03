// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_canvas::path_fast::{
    flatten_cubic, flatten_quadratic, Canvas2DFast, FillMode, GradientStopFast, LinearGradientFast,
    PaintSource, Point2D, RadialGradientFast, Spread,
};
use sex_canvas::Color;
use sex_gl::threejs_materials::{
    brdf_blinn_phong, brdf_ggx, d_ggx, distance_attenuation, encode_output_rgba8, f_schlick,
    linear_to_srgb, mat4_look_at, mat4_mul, mat4_ortho, shade_surface, spot_attenuation,
    srgb_to_linear, tone_map, v_ggx_smith_correlated, AmbientLight, DirectionalLight,
    HemisphereLight, MeshBasicMaterial, MeshLambertMaterial, MeshPhongMaterial,
    MeshPhysicalMaterial, MeshStandardMaterial, PointLight, RenderOutputConfig, SceneLights,
    ShadowMap2D, SpotLight, SurfaceInput, ThreeMaterial, ToneMapping,
};
use sex_js::idb_store::{
    IdbEngine, IdbKey, IdbRecord, IndexSpec, KeyRange, ObjectStoreOptions, TransactionMode,
};

const MAX_INPUT_LEN: usize = 8192;

struct ByteCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn next_u8(&mut self) -> u8 {
        if self.pos < self.data.len() {
            let b = self.data[self.pos];
            self.pos += 1;
            b
        } else {
            0
        }
    }

    fn next_bool(&mut self) -> bool {
        (self.next_u8() & 1) != 0
    }

    fn next_u16(&mut self) -> u16 {
        let b0 = self.next_u8();
        let b1 = self.next_u8();
        u16::from_le_bytes([b0, b1])
    }

    fn next_u32(&mut self) -> u32 {
        let mut buf = [0u8; 4];
        for slot in &mut buf {
            *slot = self.next_u8();
        }
        u32::from_le_bytes(buf)
    }

    fn next_raw_f32(&mut self) -> f32 {
        f32::from_bits(self.next_u32())
    }

    fn next_scaled_f32(&mut self, scale: f32) -> f32 {
        let raw = self.next_u16() as i16;
        (raw as f32 / 32768.0) * scale
    }

    fn next_unit_f32(&mut self) -> f32 {
        self.next_u8() as f32 / 255.0
    }

    fn next_vec3(&mut self, scale: f32) -> [f32; 3] {
        [
            self.next_scaled_f32(scale),
            self.next_scaled_f32(scale),
            self.next_scaled_f32(scale),
        ]
    }

    fn next_rgb(&mut self) -> [f32; 3] {
        [
            self.next_unit_f32() * 2.0,
            self.next_unit_f32() * 2.0,
            self.next_unit_f32() * 2.0,
        ]
    }

    fn next_color(&mut self) -> Color {
        Color::rgba(
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
        )
    }

    fn next_short_string(&mut self, max_len: usize) -> String {
        let len = (self.next_u8() as usize) % (max_len + 1);
        let mut out = String::with_capacity(len);
        for _ in 0..len {
            let b = self.next_u8();
            let ch = (b'a' + (b % 26)) as char;
            out.push(ch);
        }
        out
    }

    fn next_bytes(&mut self, max_len: usize) -> Vec<u8> {
        let len = (self.next_u8() as usize) % (max_len + 1);
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push(self.next_u8());
        }
        out
    }
}

fn fuzz_threejs_materials(cur: &mut ByteCursor<'_>) {
    // 1. ShadowMap2D setup, depth writes, triangle rasterization, and PCF sampling.
    let sm_w = 1 + (cur.next_u8() as u32 % 16);
    let sm_h = 1 + (cur.next_u8() as u32 % 16);
    let eye = cur.next_vec3(10.0);
    let target = cur.next_vec3(2.0);
    let up = cur.next_vec3(1.0);
    let view = mat4_look_at(eye, target, up);
    let ortho = mat4_ortho(
        -5.0 - cur.next_unit_f32() * 5.0,
        5.0 + cur.next_unit_f32() * 5.0,
        -5.0 - cur.next_unit_f32() * 5.0,
        5.0 + cur.next_unit_f32() * 5.0,
        0.1,
        25.0,
    );
    let light_vp = mat4_mul(&ortho, &view);
    let mut shadow_map = ShadowMap2D::with_matrix(sm_w, sm_h, light_vp);
    shadow_map.clear(1.0);
    shadow_map.set_depth(cur.next_u8() as u32, cur.next_u8() as u32, cur.next_unit_f32());
    shadow_map.write_depth_min(
        cur.next_u8() as u32 % sm_w,
        cur.next_u8() as u32 % sm_h,
        cur.next_unit_f32(),
    );

    let tri_count = (cur.next_u8() as usize) % 4;
    for _ in 0..tri_count {
        let v0 = cur.next_vec3(6.0);
        let v1 = cur.next_vec3(6.0);
        let v2 = cur.next_vec3(6.0);
        shadow_map.rasterize_world_triangle(v0, v1, v2);
    }

    let _ = shadow_map.get_depth_clamped(cur.next_u8() as i32 - 128, cur.next_u8() as i32 - 128);
    let _ = shadow_map.project_world_point(cur.next_vec3(10.0));
    let _ = shadow_map.sample_pcf_3x3(
        [cur.next_scaled_f32(2.0), cur.next_scaled_f32(2.0)],
        cur.next_unit_f32(),
    );
    let _ = shadow_map.sample_world_position(cur.next_vec3(6.0), cur.next_vec3(1.0));

    // 2. SceneLights with all 5 light types + shadow map references (valid & out-of-range).
    let mut lights = SceneLights::new();
    let sm_idx = lights.add_shadow_map(shadow_map);
    lights.ambient.push(AmbientLight {
        color: cur.next_rgb(),
        intensity: cur.next_scaled_f32(4.0),
    });
    let hemi = HemisphereLight {
        sky_color: cur.next_rgb(),
        ground_color: cur.next_rgb(),
        intensity: cur.next_scaled_f32(4.0),
        up_direction: cur.next_vec3(1.0),
    };
    let _ = hemi.evaluate_irradiance(cur.next_vec3(1.0));
    lights.hemisphere.push(hemi);
    lights.directional.push(DirectionalLight {
        direction: cur.next_vec3(2.0),
        color: cur.next_rgb(),
        intensity: cur.next_scaled_f32(5.0),
        shadow_map: if cur.next_bool() { Some(sm_idx) } else { Some(99) },
    });
    lights.point.push(PointLight {
        position: cur.next_vec3(8.0),
        color: cur.next_rgb(),
        intensity: cur.next_scaled_f32(10.0),
        distance: cur.next_scaled_f32(20.0),
        decay: cur.next_scaled_f32(4.0),
        shadow_map: if cur.next_bool() { Some(sm_idx) } else { None },
    });
    lights.spot.push(SpotLight {
        position: cur.next_vec3(8.0),
        direction: cur.next_vec3(2.0),
        color: cur.next_rgb(),
        intensity: cur.next_scaled_f32(10.0),
        distance: cur.next_scaled_f32(20.0),
        decay: cur.next_scaled_f32(4.0),
        angle: cur.next_scaled_f32(4.0),
        penumbra: cur.next_scaled_f32(2.0),
        shadow_map: if cur.next_bool() { Some(sm_idx) } else { None },
    });

    // 3. Direct math, attenuation, BRDF, and tone-mapping helpers with raw/arbitrary floats.
    let raw_a = cur.next_raw_f32();
    let raw_b = cur.next_raw_f32();
    let raw_c = cur.next_raw_f32();
    let _ = distance_attenuation(raw_a, raw_b, raw_c);
    let _ = spot_attenuation(raw_a, raw_b, raw_c);
    let _ = f_schlick([raw_a, raw_b, raw_c], raw_a, raw_b);
    let _ = d_ggx(raw_a, raw_b);
    let _ = v_ggx_smith_correlated(raw_a, raw_b, raw_c);
    let _ = brdf_ggx(
        cur.next_vec3(1.0),
        cur.next_unit_f32(),
        cur.next_vec3(1.0),
        cur.next_rgb(),
        cur.next_vec3(1.0),
    );
    let _ = brdf_blinn_phong(
        cur.next_vec3(1.0),
        raw_a,
        cur.next_vec3(1.0),
        cur.next_rgb(),
        cur.next_vec3(1.0),
    );
    let lin = srgb_to_linear([raw_a, raw_b, raw_c]);
    let _ = linear_to_srgb(lin);

    // 4. Shade all 5 ThreeMaterial variants across all ToneMapping modes.
    let surface = SurfaceInput {
        position: cur.next_vec3(5.0),
        normal: if cur.next_bool() {
            cur.next_vec3(1.0)
        } else {
            [raw_a, raw_b, raw_c]
        },
        camera_position: cur.next_vec3(10.0),
        clearcoat_normal: if cur.next_bool() {
            Some(cur.next_vec3(1.0))
        } else {
            None
        },
        vertex_color: cur.next_rgb(),
        ao: cur.next_scaled_f32(2.0),
        env_radiance: if cur.next_bool() {
            Some(cur.next_rgb())
        } else {
            None
        },
    };

    let tone_modes = [
        ToneMapping::NoToneMapping,
        ToneMapping::LinearToneMapping,
        ToneMapping::ReinhardToneMapping,
        ToneMapping::AcesFilmicToneMapping,
    ];
    let tm = tone_modes[cur.next_u8() as usize % tone_modes.len()];
    let out_cfg = RenderOutputConfig {
        tone_mapping: tm,
        exposure: cur.next_scaled_f32(4.0),
        output_srgb: cur.next_bool(),
    };
    let _ = tone_map(lin, tm, out_cfg.exposure);
    let _ = encode_output_rgba8(
        lin,
        cur.next_scaled_f32(2.0),
        tm,
        out_cfg.exposure,
        out_cfg.output_srgb,
    );

    let std_mat = MeshStandardMaterial {
        color: cur.next_rgb(),
        roughness: cur.next_scaled_f32(2.0),
        metalness: cur.next_scaled_f32(2.0),
        emissive: cur.next_rgb(),
        emissive_intensity: cur.next_scaled_f32(3.0),
        env_map_intensity: cur.next_scaled_f32(2.0),
        opacity: cur.next_scaled_f32(2.0),
        alpha_test: cur.next_unit_f32(),
        ao_map_intensity: cur.next_scaled_f32(2.0),
        receive_shadow: cur.next_bool(),
        tone_mapped: cur.next_bool(),
    };

    let materials = [
        ThreeMaterial::Basic(MeshBasicMaterial {
            color: cur.next_rgb(),
            opacity: cur.next_scaled_f32(2.0),
            alpha_test: cur.next_unit_f32(),
            ao_map_intensity: cur.next_scaled_f32(2.0),
            tone_mapped: cur.next_bool(),
        }),
        ThreeMaterial::Lambert(MeshLambertMaterial {
            color: cur.next_rgb(),
            emissive: cur.next_rgb(),
            emissive_intensity: cur.next_scaled_f32(2.0),
            opacity: cur.next_scaled_f32(2.0),
            alpha_test: cur.next_unit_f32(),
            ao_map_intensity: cur.next_scaled_f32(2.0),
            receive_shadow: cur.next_bool(),
            tone_mapped: cur.next_bool(),
        }),
        ThreeMaterial::Phong(MeshPhongMaterial {
            color: cur.next_rgb(),
            specular: cur.next_rgb(),
            shininess: cur.next_scaled_f32(128.0),
            emissive: cur.next_rgb(),
            emissive_intensity: cur.next_scaled_f32(2.0),
            opacity: cur.next_scaled_f32(2.0),
            alpha_test: cur.next_unit_f32(),
            ao_map_intensity: cur.next_scaled_f32(2.0),
            receive_shadow: cur.next_bool(),
            tone_mapped: cur.next_bool(),
        }),
        ThreeMaterial::Standard(std_mat),
        ThreeMaterial::Physical(MeshPhysicalMaterial {
            base: std_mat,
            clearcoat: cur.next_scaled_f32(2.0),
            clearcoat_roughness: cur.next_scaled_f32(2.0),
            ior: cur.next_scaled_f32(4.0),
            specular_intensity: cur.next_scaled_f32(2.0),
            specular_color: cur.next_rgb(),
        }),
    ];

    for mat in &materials {
        let out = shade_surface(mat, &surface, &lights, &out_cfg);
        let _ = out.packed_u32();
    }
}

fn fuzz_canvas_path_fast(cur: &mut ByteCursor<'_>) {
    let width = 1 + (cur.next_u8() as usize % 32);
    let height = 1 + (cur.next_u8() as usize % 32);
    let mut buf = vec![0u32; width * height];

    let Some(mut ctx) = Canvas2DFast::new(&mut buf, width, height) else {
        return;
    };
    ctx.clear(cur.next_color());
    ctx.set_tolerance(cur.next_scaled_f32(2.0));

    // Transform stack ops (including extra restores to verify underflow safety).
    let tx_ops = (cur.next_u8() as usize) % 8;
    for _ in 0..tx_ops {
        match cur.next_u8() % 5 {
            0 => ctx.save(),
            1 => {
                let _ = ctx.restore();
            }
            2 => ctx.translate(cur.next_scaled_f32(32.0), cur.next_scaled_f32(32.0)),
            3 => ctx.rotate(cur.next_scaled_f32(6.283)),
            _ => ctx.scale(cur.next_scaled_f32(3.0), cur.next_scaled_f32(3.0)),
        }
    }

    // Build path verbs.
    ctx.begin_path();
    let verb_count = 1 + ((cur.next_u8() as usize) % 24);
    for _ in 0..verb_count {
        match cur.next_u8() % 6 {
            0 => ctx.move_to(cur.next_scaled_f32(40.0), cur.next_scaled_f32(40.0)),
            1 => ctx.line_to(cur.next_scaled_f32(40.0), cur.next_scaled_f32(40.0)),
            2 => ctx.quadratic_to(
                cur.next_scaled_f32(40.0),
                cur.next_scaled_f32(40.0),
                cur.next_scaled_f32(40.0),
                cur.next_scaled_f32(40.0),
            ),
            3 => ctx.cubic_to(
                cur.next_scaled_f32(40.0),
                cur.next_scaled_f32(40.0),
                cur.next_scaled_f32(40.0),
                cur.next_scaled_f32(40.0),
                cur.next_scaled_f32(40.0),
                cur.next_scaled_f32(40.0),
            ),
            4 => ctx.rect(
                cur.next_scaled_f32(32.0),
                cur.next_scaled_f32(32.0),
                cur.next_scaled_f32(32.0),
                cur.next_scaled_f32(32.0),
            ),
            _ => ctx.close_path(),
        }
    }

    // Build gradient stops (0..=5 stops, including out-of-range / raw offsets).
    let stop_count = (cur.next_u8() as usize) % 6;
    let mut stops = Vec::with_capacity(stop_count);
    for _ in 0..stop_count {
        let offset = if cur.next_bool() {
            cur.next_scaled_f32(2.0)
        } else {
            cur.next_raw_f32()
        };
        stops.push(GradientStopFast::new(offset, cur.next_color()));
    }

    let spreads = [Spread::Pad, Spread::Repeat, Spread::Reflect];
    let spread = spreads[cur.next_u8() as usize % spreads.len()];
    let lut_size = 2 + (cur.next_u8() as usize % 62);

    let lin_grad = LinearGradientFast::with_lut_size(
        cur.next_scaled_f32(32.0),
        cur.next_scaled_f32(32.0),
        cur.next_scaled_f32(32.0),
        cur.next_scaled_f32(32.0),
        &stops,
        spread,
        lut_size,
    );
    let rad_grad = if cur.next_bool() {
        RadialGradientFast::simple(
            cur.next_scaled_f32(32.0),
            cur.next_scaled_f32(32.0),
            cur.next_scaled_f32(32.0),
            &stops,
            spread,
        )
    } else {
        RadialGradientFast::with_lut_size(
            cur.next_scaled_f32(32.0),
            cur.next_scaled_f32(32.0),
            cur.next_scaled_f32(16.0),
            cur.next_scaled_f32(32.0),
            cur.next_scaled_f32(32.0),
            cur.next_scaled_f32(32.0),
            &stops,
            spread,
            lut_size,
        )
    };

    let mode = if cur.next_bool() {
        FillMode::NonZero
    } else {
        FillMode::EvenOdd
    };

    match cur.next_u8() % 3 {
        0 => ctx.fill(mode, PaintSource::Solid(cur.next_color())),
        1 => ctx.fill(mode, PaintSource::Linear(&lin_grad)),
        _ => ctx.fill(mode, PaintSource::Radial(&rad_grad)),
    }

    let _ = ctx.pixel(cur.next_u8() as usize, cur.next_u8() as usize);

    // Direct Bezier flattening edge cases.
    let mut flat = Vec::new();
    flatten_quadratic(
        Point2D::new(cur.next_scaled_f32(64.0), cur.next_scaled_f32(64.0)),
        Point2D::new(cur.next_scaled_f32(64.0), cur.next_scaled_f32(64.0)),
        Point2D::new(cur.next_scaled_f32(64.0), cur.next_scaled_f32(64.0)),
        cur.next_unit_f32().max(0.05),
        &mut flat,
    );
    flatten_cubic(
        Point2D::new(cur.next_scaled_f32(64.0), cur.next_scaled_f32(64.0)),
        Point2D::new(cur.next_scaled_f32(64.0), cur.next_scaled_f32(64.0)),
        Point2D::new(cur.next_scaled_f32(64.0), cur.next_scaled_f32(64.0)),
        Point2D::new(cur.next_scaled_f32(64.0), cur.next_scaled_f32(64.0)),
        cur.next_unit_f32().max(0.05),
        &mut flat,
    );
}

fn next_idb_key(cur: &mut ByteCursor<'_>, depth: u8) -> IdbKey {
    let kind = cur.next_u8() % if depth == 0 { 4 } else { 3 };
    match kind {
        0 => {
            let raw = f64::from(cur.next_raw_f32());
            IdbKey::number(raw).unwrap_or_else(|_| IdbKey::int(cur.next_u8() as i64 - 128))
        }
        1 => IdbKey::string(cur.next_short_string(8)),
        2 => IdbKey::binary(cur.next_bytes(8)),
        _ => {
            let len = (cur.next_u8() as usize) % 3;
            let mut items = Vec::with_capacity(len);
            for _ in 0..len {
                items.push(next_idb_key(cur, depth + 1));
            }
            IdbKey::array(items)
        }
    }
}

fn next_key_range(cur: &mut ByteCursor<'_>) -> KeyRange {
    match cur.next_u8() % 4 {
        0 => KeyRange::only(next_idb_key(cur, 1)),
        1 => KeyRange::lower_bound(next_idb_key(cur, 1), cur.next_bool()),
        2 => KeyRange::upper_bound(next_idb_key(cur, 1), cur.next_bool()),
        _ => {
            let a = next_idb_key(cur, 1);
            let b = next_idb_key(cur, 1);
            let lo_open = cur.next_bool();
            let hi_open = cur.next_bool();
            KeyRange::bound(a.clone(), b, lo_open, hi_open).unwrap_or_else(|_| KeyRange::only(a))
        }
    }
}

fn fuzz_idb_store(cur: &mut ByteCursor<'_>) {
    let mut engine = IdbEngine::new();
    let db_name = if cur.next_bool() { "fuzz_db" } else { "alt_db" };
    let version = 1 + (cur.next_u8() as u64 % 4);
    let Ok(db) = engine.open_db(db_name, version) else {
        return;
    };

    // VersionChange transaction: create stores and secondary indexes.
    {
        if let Ok(mut tx) = db.transaction(&[], TransactionMode::VersionChange) {
            let opts_a = ObjectStoreOptions::new().with_auto_increment(cur.next_bool());
            let _ = tx.create_object_store("items", opts_a);
            let opts_b = ObjectStoreOptions::new()
                .with_key_path("id")
                .with_auto_increment(true);
            let _ = tx.create_object_store("meta", opts_b);

            let _ = tx.create_index(
                "items",
                IndexSpec::new("by_tag", "tag", cur.next_bool(), cur.next_bool()),
            );
            let _ = tx.create_index(
                "items",
                IndexSpec::new("by_score", "score", cur.next_bool(), false),
            );
            let _ = tx.commit();
        }
    }

    // Run arbitrary transactions (ReadWrite / ReadOnly, commit / abort / drop).
    let tx_rounds = 1 + ((cur.next_u8() as usize) % 6);
    for _ in 0..tx_rounds {
        let mode = match cur.next_u8() % 3 {
            0 => TransactionMode::ReadWrite,
            1 => TransactionMode::ReadOnly,
            _ => TransactionMode::VersionChange,
        };
        let scope: &[&str] = if mode == TransactionMode::VersionChange {
            &[]
        } else {
            &["items", "meta"]
        };
        let Ok(mut tx) = db.transaction(scope, mode) else {
            continue;
        };

        let op_count = 1 + ((cur.next_u8() as usize) % 10);
        for _ in 0..op_count {
            let store = if cur.next_bool() { "items" } else { "meta" };
            match cur.next_u8() % 11 {
                0 => {
                    let key = if cur.next_bool() {
                        Some(next_idb_key(cur, 0))
                    } else {
                        None
                    };
                    let rec = IdbRecord::new(cur.next_bytes(16))
                        .with_index_key("tag", next_idb_key(cur, 1))
                        .with_index_keys("tag", vec![next_idb_key(cur, 1)])
                        .with_index_key("score", next_idb_key(cur, 1));
                    let _ = tx.put(store, key, rec);
                }
                1 => {
                    let key = if cur.next_bool() {
                        Some(next_idb_key(cur, 0))
                    } else {
                        None
                    };
                    let rec = IdbRecord::from_text(&cur.next_short_string(12))
                        .with_index_key("tag", next_idb_key(cur, 1));
                    let _ = tx.add(store, key, rec);
                }
                2 => {
                    let k = next_idb_key(cur, 0);
                    let _ = tx.get(store, &k);
                }
                3 => {
                    let r = next_key_range(cur);
                    let _ = tx.get_all(store, Some(&r));
                }
                4 => {
                    let k = next_idb_key(cur, 0);
                    let _ = tx.delete(store, &k);
                }
                5 => {
                    let r = next_key_range(cur);
                    let _ = tx.delete_range(store, &r);
                }
                6 => {
                    let r = next_key_range(cur);
                    let _ = tx.count(store, Some(&r));
                }
                7 => {
                    let k = next_idb_key(cur, 1);
                    let _ = tx.index_get("items", "by_tag", &k);
                    let _ = tx.index_get_key("items", "by_tag", &k);
                }
                8 => {
                    let r = next_key_range(cur);
                    let _ = tx.index_get_all("items", "by_tag", Some(&r));
                    let _ = tx.index_count("items", "by_score", Some(&r));
                }
                9 => {
                    let _ = tx.clear(store);
                }
                _ => {
                    let _ = tx.is_active();
                    let _ = tx.mode();
                }
            }
        }

        match cur.next_u8() % 3 {
            0 => {
                let _ = tx.commit();
            }
            1 => tx.abort(),
            _ => drop(tx),
        }
    }

    if cur.next_bool() {
        let _ = engine.delete_db(db_name);
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }
    let mut cur = ByteCursor::new(data);
    match cur.next_u8() % 4 {
        0 => fuzz_threejs_materials(&mut cur),
        1 => fuzz_canvas_path_fast(&mut cur),
        2 => fuzz_idb_store(&mut cur),
        _ => {
            fuzz_threejs_materials(&mut cur);
            fuzz_canvas_path_fast(&mut cur);
            fuzz_idb_store(&mut cur);
        }
    }
});
