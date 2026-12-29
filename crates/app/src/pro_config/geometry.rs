use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI};

use csclient_steam::settings::Crosshair;

#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub left: f32,
    pub top: f32,
    pub w: f32,
    pub h: f32,
    pub round: bool,
    pub stroke: f32,
    pub rgba: [u8; 4],
    pub commands: String,
}

fn number(value: Option<f32>, default: f32) -> f32 {
    value.filter(|n| n.is_finite()).unwrap_or(default)
}

// Valores de visualização não são gravados nas convars ausentes.
pub fn controls(c: &Crosshair) -> [f32; 17] {
    [
        c.cl_crosshairstyle.filter(|&n| n <= 9).unwrap_or(4).into(),
        number(c.cl_crosshair_length, 8.),
        number(c.cl_crosshair_gap, 4.),
        number(c.cl_crosshair_thickness, 2.),
        c.cl_crosshaircolor_a.unwrap_or(255).into(),
        c.cl_crosshaircolor_r.unwrap_or(0).into(),
        c.cl_crosshaircolor_g.unwrap_or(255).into(),
        c.cl_crosshaircolor_b.unwrap_or(0).into(),
        c.cl_crosshair_drawoutline
            .filter(|&n| n <= 2)
            .unwrap_or(0)
            .into(),
        c.cl_crosshairoutline_a.unwrap_or(255).into(),
        c.cl_crosshairoutline_r.unwrap_or(0).into(),
        c.cl_crosshairoutline_g.unwrap_or(0).into(),
        c.cl_crosshairoutline_b.unwrap_or(0).into(),
        number(c.cl_crosshair_dynamic_spread_limit, 255.),
        u8::from(c.cl_crosshairdot.unwrap_or(false)).into(),
        u8::from(c.cl_crosshair_t.unwrap_or(false)).into(),
        u8::from(c.cl_crosshair_recoil.unwrap_or(false)).into(),
    ]
}

pub fn quad(c: &Crosshair) -> f32 {
    number(c.cl_crosshair_dynamic_maxdist_splitratio, 0.35).clamp(0., 1.)
}

impl Part {
    fn rect(left: f32, top: f32, w: f32, h: f32, rgba: [u8; 4]) -> Self {
        Self {
            left,
            top,
            w,
            h,
            round: false,
            stroke: 0.,
            rgba,
            commands: String::new(),
        }
    }

    fn border(inner: f32, stroke: f32, round: bool, rgba: [u8; 4]) -> Self {
        let outer = inner + stroke;
        Self {
            round,
            stroke,
            ..Self::rect(-outer, -outer, 2. * outer, 2. * outer, rgba)
        }
    }

    fn arc(radius: f32, stroke: f32, center: f32, half_angle: f32, rgba: [u8; 4]) -> Self {
        let point = |angle: f32| (radius * angle.cos(), radius * angle.sin());
        let (x, y) = point(center - half_angle);
        let (end_x, end_y) = point(center + half_angle);
        let commands = if half_angle >= PI {
            let (mid_x, mid_y) = point(center);
            format!(
                "M {x} {y} A {radius} {radius} 0 0 1 {mid_x} {mid_y} A {radius} {radius} 0 0 1 {x} {y}"
            )
        } else {
            let large = u8::from(half_angle > FRAC_PI_2);
            format!("M {x} {y} A {radius} {radius} 0 {large} 1 {end_x} {end_y}")
        };
        Self {
            round: true,
            stroke,
            commands,
            ..Self::rect(-radius, -radius, 2. * radius, 2. * radius, rgba)
        }
    }

    fn asymmetric_outline(&self, pad: f32, rgba: [u8; 4], result: &mut Vec<Self>) {
        let left = self.left - pad;
        let top = self.top - pad;
        let w = self.w + pad;
        let h = self.h + pad;
        if self.round {
            for (dx, dy) in [(0., 0.), (-pad, 0.), (0., -pad), (-pad, -pad)] {
                result.push(Self {
                    left: self.left + dx,
                    top: self.top + dy,
                    rgba,
                    ..self.clone()
                });
            }
        } else if self.stroke == 0. || self.w - 2. * self.stroke <= pad {
            result.push(Self::rect(left, top, w, h, rgba));
        } else {
            let band = self.stroke + pad;
            let middle = h - 2. * band;
            result.extend([
                Self::rect(left, top, w, band, rgba),
                Self::rect(left, top + band, band, middle, rgba),
                Self::rect(left + w - band, top + band, band, middle, rgba),
                Self::rect(left, top + h - band, w, band, rgba),
            ]);
        }
    }
}

pub fn parts(c: &Crosshair, height: f32) -> Vec<Part> {
    if !height.is_finite() || height <= 0. {
        return Vec::new();
    }
    let reference = c.cl_crosshair_screen_height.filter(|n| *n > 0.);
    // Limita magnitudes extremas antes de montar as caixas e os caminhos.
    let i = (height / number(reference, 1080.)).min(1_000_000.);
    let a = (height / 1080.).min(1_000_000.);
    let [
        style,
        length,
        gap,
        thickness,
        alpha,
        r,
        g,
        b,
        outline,
        oa,
        or,
        og,
        ob,
        limit,
        dot,
        t,
        _,
    ] = controls(c);
    let scaled = |n: f32| n.clamp(-1_000_000., 1_000_000.) * i;
    let width = scaled(thickness).round().max(1.);
    let length = scaled(length).round();
    let gap = scaled(gap);
    let limit = 64. * a + scaled(limit);
    let dynamic = 7. * a;
    let limited = dynamic.min(limit);
    let dot = dot != 0. || style == 6.;
    let ring = if dot {
        dynamic.max(width + 2. * a)
    } else {
        dynamic
    };
    let rgba = [r as u8, g as u8, b as u8, alpha as u8];
    let outline_rgba = [or as u8, og as u8, ob as u8, oa as u8];
    let pad = a.round().max(1.);

    let mut shapes = Vec::new();
    let mut outlines = Vec::new();
    let mut cross = |distance: f32| {
        if length <= 0. {
            return;
        }
        let half = width / 2.;
        shapes.extend([
            Part::rect(distance, -half, length, width, rgba),
            Part::rect(-distance - length, -half, length, width, rgba),
            Part::rect(-half, distance, width, length, rgba),
        ]);
        if t == 0. {
            shapes.push(Part::rect(-half, -distance - length, width, length, rgba));
        }
    };
    match style as u8 {
        0 => cross(limited),
        1 => shapes.push(Part::border(ring, width, true, rgba)),
        2 => cross(gap + (limited * 5. / 7.).min(limit)),
        3 => shapes.push(Part::border(gap.max(0.), width, true, rgba)),
        4 | 5 => cross(gap),
        7 => {
            cross(gap);
            shapes.push(Part::border(ring, width, true, rgba));
        }
        8 => shapes.push(Part::border(gap.max(0.), width, false, rgba)),
        9 => {
            let half_angle = FRAC_PI_4 * quad(c);
            if half_angle > 0. {
                let radius = gap.max(0.) + width / 2.;
                for diagonal in 0..4 {
                    let center = FRAC_PI_4 + diagonal as f32 * FRAC_PI_2;
                    let arc = Part::arc(radius, width, center, half_angle, rgba);
                    if outline == 1. {
                        outlines.push(Part::arc(
                            radius,
                            width + 2. * pad,
                            center,
                            (half_angle + pad / radius).min(PI),
                            outline_rgba,
                        ));
                    } else if outline == 2. {
                        arc.asymmetric_outline(pad, outline_rgba, &mut outlines);
                    }
                    shapes.push(arc);
                }
            }
        }
        _ => {}
    }
    if dot {
        shapes.push(Part::rect(-width / 2., -width / 2., width, width, rgba));
    }
    for part in shapes.iter().filter(|part| part.commands.is_empty()) {
        if outline == 1. {
            outlines.push(Part {
                left: part.left - pad,
                top: part.top - pad,
                w: part.w + 2. * pad,
                h: part.h + 2. * pad,
                stroke: if part.stroke > 0. {
                    part.stroke + 2. * pad
                } else {
                    0.
                },
                rgba: outline_rgba,
                ..part.clone()
            });
        } else if outline == 2. {
            part.asymmetric_outline(pad, outline_rgba, &mut outlines);
        }
    }
    outlines.extend(shapes);
    outlines
}

#[cfg(test)]
mod tests {
    use super::*;

    const GREEN: [u8; 4] = [0, 255, 0, 255];

    fn dimensions(parts: &[Part]) -> Vec<[f32; 5]> {
        parts
            .iter()
            .map(|p| [p.left, p.top, p.w, p.h, p.stroke])
            .collect()
    }

    #[test]
    fn all_styles_at_1080_and_540() {
        for (height, half, width, length, gap, dynamic, legacy) in [
            (1080., 1., 2., 8., 4., 7., 9.),
            (540., 0.5, 1., 4., 2., 3.5, 4.5),
        ] {
            let cross = |gap| {
                vec![
                    [gap, -half, length, width, 0.],
                    [-gap - length, -half, length, width, 0.],
                    [-half, gap, width, length, 0.],
                    [-half, -gap - length, width, length, 0.],
                ]
            };
            let dynamic_ring = [
                -dynamic - width,
                -dynamic - width,
                18. * half,
                18. * half,
                width,
            ];
            let gap_border = [-gap - width, -gap - width, 12. * half, 12. * half, width];
            let mut combined = cross(gap);
            combined.push(dynamic_ring);
            let cases = [
                (cross(dynamic), vec![false; 4]),
                (vec![dynamic_ring], vec![true]),
                (cross(legacy), vec![false; 4]),
                (vec![gap_border], vec![true]),
                (cross(gap), vec![false; 4]),
                (cross(gap), vec![false; 4]),
                (vec![[-half, -half, width, width, 0.]], vec![false]),
                (combined, vec![false, false, false, false, true]),
                (vec![gap_border], vec![false]),
                (
                    vec![[-5. * half, -5. * half, 10. * half, 10. * half, width]; 4],
                    vec![true; 4],
                ),
            ];
            for (style, (expected, round)) in cases.into_iter().enumerate() {
                let c = Crosshair {
                    cl_crosshairstyle: Some(style as u8),
                    ..Default::default()
                };
                let actual = parts(&c, height);
                assert_eq!(dimensions(&actual), expected, "{style} a {height}");
                assert_eq!(actual.iter().map(|p| p.round).collect::<Vec<_>>(), round);
                assert!(actual.iter().all(|p| p.rgba == GREEN));
                assert!(actual.iter().all(|p| p.commands.is_empty() == (style != 9)));
                if style == 9 {
                    let endpoints = [
                        [4.36248, 2.443106, 2.443106, 4.36248],
                        [-2.443106, 4.36248, -4.36248, 2.443106],
                        [-4.36248, -2.443106, -2.443106, -4.36248],
                        [2.443106, -4.36248, 4.36248, -2.443106],
                    ];
                    for (part, expected) in actual.iter().zip(endpoints) {
                        assert_arc(part, 5. * half, expected.map(|n| n * half));
                    }
                }
            }
        }
    }

    fn assert_arc(part: &Part, radius: f32, endpoints: [f32; 4]) {
        let tokens: Vec<_> = part.commands.split_whitespace().collect();
        assert_eq!(tokens.len(), 11);
        assert_eq!([tokens[0], tokens[3]], ["M", "A"]);
        assert_eq!(&tokens[6..9], ["0", "0", "1"]);
        for index in [4, 5] {
            assert_eq!(tokens[index].parse::<f32>().unwrap(), radius);
        }
        for (index, expected) in [1, 2, 9, 10].into_iter().zip(endpoints) {
            let actual = tokens[index].parse::<f32>().unwrap();
            assert!(
                (actual - expected).abs() < 0.00001,
                "{actual} != {expected}"
            );
        }
    }

    #[test]
    fn reference_height_rounding_and_resting_limit() {
        let mut c = Crosshair {
            cl_crosshair_screen_height: Some(960.),
            cl_crosshair_length: Some(4.),
            cl_crosshair_thickness: Some(3.),
            cl_crosshair_gap: Some(-2.),
            cl_crosshair_t: Some(true),
            ..Default::default()
        };
        assert_eq!(
            dimensions(&parts(&c, 1080.)),
            [
                [-2.25, -1.5, 5., 3., 0.],
                [-2.75, -1.5, 5., 3., 0.],
                [-1.5, -2.25, 3., 5., 0.],
            ]
        );
        assert_eq!(dimensions(&parts(&c, 540.))[0], [-1.125, -1., 2., 2., 0.]);
        c.cl_crosshair_dynamic_spread_limit = Some(-56.);
        c.cl_crosshairstyle = Some(0);
        assert_eq!(parts(&c, 1080.)[0].left, 1.);
        c.cl_crosshairstyle = Some(2);
        assert_eq!(parts(&c, 1080.)[0].left, -2.25 + 5. / 7.);
        c.cl_crosshair_dynamic_spread_limit = Some(-64.);
        assert_eq!(parts(&c, 1080.)[0].left, -10.25);
        c.cl_crosshair_length = Some(0.);
        assert!(parts(&c, 1080.).is_empty());
        c.cl_crosshair_length = Some(-1.);
        assert!(parts(&c, 1080.).is_empty());
    }

    #[test]
    fn ring_has_inner_radius_and_leaves_room_for_square_dot() {
        let mut c = Crosshair {
            cl_crosshairstyle: Some(1),
            cl_crosshair_thickness: Some(10.),
            cl_crosshairdot: Some(true),
            ..Default::default()
        };
        for (height, expected) in [
            (
                1080.,
                [[-22., -22., 44., 44., 10.], [-5., -5., 10., 10., 0.]],
            ),
            (540., [[-11., -11., 22., 22., 5.], [-2.5, -2.5, 5., 5., 0.]]),
        ] {
            let actual = parts(&c, height);
            assert_eq!(dimensions(&actual), expected);
            assert!(actual[0].round);
            assert!(!actual[1].round);
        }
        c.cl_crosshair_gap = Some(-4.);
        for style in [3, 8] {
            c.cl_crosshairstyle = Some(style);
            assert_eq!(
                dimensions(&parts(&c, 1080.))[0],
                [-10., -10., 20., 20., 10.]
            );
        }
        c.cl_crosshairstyle = Some(9);
        c.cl_crosshairdot = None;
        c.cl_crosshair_dynamic_maxdist_splitratio = Some(0.);
        assert!(parts(&c, 1080.).is_empty());
        c.cl_crosshair_dynamic_maxdist_splitratio = Some(0.35);
        assert_eq!(
            dimensions(&parts(&c, 1080.)),
            [[-5., -5., 10., 10., 10.]; 4]
        );
    }

    #[test]
    fn outlines_expand_and_precede_all_foreground() {
        let mut c = Crosshair {
            cl_crosshairstyle: Some(6),
            cl_crosshair_drawoutline: Some(1),
            cl_crosshaircolor_a: Some(120),
            cl_crosshairoutline_r: Some(1),
            cl_crosshairoutline_g: Some(2),
            cl_crosshairoutline_b: Some(3),
            cl_crosshairoutline_a: Some(90),
            ..Default::default()
        };
        for (height, symmetric, asymmetric, foreground) in [
            (
                540.,
                [-1.5, -1.5, 3., 3., 0.],
                [-1.5, -1.5, 2., 2., 0.],
                [-0.5, -0.5, 1., 1., 0.],
            ),
            (
                1080.,
                [-2., -2., 4., 4., 0.],
                [-2., -2., 3., 3., 0.],
                [-1., -1., 2., 2., 0.],
            ),
            (
                2160.,
                [-4., -4., 8., 8., 0.],
                [-4., -4., 6., 6., 0.],
                [-2., -2., 4., 4., 0.],
            ),
        ] {
            for (mode, expected) in [(1, symmetric), (2, asymmetric)] {
                c.cl_crosshair_drawoutline = Some(mode);
                let actual = parts(&c, height);
                assert_eq!(dimensions(&actual), [expected, foreground]);
                assert_eq!(actual[0].rgba, [1, 2, 3, 90]);
                assert_eq!(actual[1].rgba, [0, 255, 0, 120]);
            }
        }
        c.cl_crosshairstyle = Some(7);
        c.cl_crosshair_drawoutline = Some(1);
        let actual = parts(&c, 1080.);
        assert_eq!(dimensions(&actual)[4], [-10., -10., 20., 20., 4.]);
        assert_eq!(dimensions(&actual)[9], [-9., -9., 18., 18., 2.]);
        assert!(actual[..5].iter().all(|p| p.rgba == [1, 2, 3, 90]));
        assert!(actual[5..].iter().all(|p| p.rgba == [0, 255, 0, 120]));
        c.cl_crosshair_drawoutline = Some(2);
        let actual = parts(&c, 1080.);
        let bounds = dimensions(&actual);
        assert_eq!(
            bounds[4..8],
            [
                [-9., -9., 18., 18., 2.],
                [-10., -9., 18., 18., 2.],
                [-9., -10., 18., 18., 2.],
                [-10., -10., 18., 18., 2.],
            ]
        );
        assert!(actual[4..8].iter().all(|p| p.round));

        c.cl_crosshairstyle = Some(8);
        assert_eq!(
            dimensions(&parts(&c, 1080.)),
            [
                [-7., -7., 13., 3., 0.],
                [-7., -4., 3., 7., 0.],
                [3., -4., 3., 7., 0.],
                [-7., 3., 13., 3., 0.],
                [-6., -6., 12., 12., 2.],
            ]
        );
    }

    #[test]
    fn arc_contours_extend_the_sweep_or_translate_the_path() {
        let mut c = Crosshair {
            cl_crosshairstyle: Some(9),
            cl_crosshair_drawoutline: Some(1),
            ..Default::default()
        };
        let actual = parts(&c, 1080.);
        assert_eq!(dimensions(&actual)[..4], [[-5., -5., 10., 10., 4.]; 4]);
        assert_eq!(dimensions(&actual)[4..], [[-5., -5., 10., 10., 2.]; 4]);
        assert_arc(&actual[0], 5., [4.760891, 1.527716, 1.527716, 4.760891]);
        c.cl_crosshair_drawoutline = Some(2);
        let actual = parts(&c, 540.);
        assert_eq!(actual.len(), 20);
        for (copies, original) in actual[..16].as_chunks::<4>().0.iter().zip(&actual[16..]) {
            assert_eq!(
                dimensions(copies),
                [
                    [-2.5, -2.5, 5., 5., 1.],
                    [-3.5, -2.5, 5., 5., 1.],
                    [-2.5, -3.5, 5., 5., 1.],
                    [-3.5, -3.5, 5., 5., 1.],
                ]
            );
            assert!(copies.iter().all(|part| part.commands == original.commands));
        }
    }

    #[test]
    fn invalid_or_extreme_inputs_are_safe() {
        for n in [0., -1., f32::NAN, f32::INFINITY] {
            let c = Crosshair {
                cl_crosshair_screen_height: Some(n),
                ..Default::default()
            };
            assert!(parts(&c, n).is_empty());
            assert_eq!(parts(&c, 200.), parts(&Crosshair::default(), 200.));
        }
        let c = Crosshair {
            cl_crosshairstyle: Some(9),
            cl_crosshair_drawoutline: Some(1),
            cl_crosshair_screen_height: Some(f32::MIN_POSITIVE),
            cl_crosshair_gap: Some(f32::MAX),
            cl_crosshair_thickness: Some(f32::NEG_INFINITY),
            cl_crosshair_dynamic_maxdist_splitratio: Some(f32::NAN),
            ..Default::default()
        };
        let actual = parts(&c, f32::MAX);
        assert_eq!(actual.len(), 8);
        assert!(
            dimensions(&actual)
                .into_iter()
                .flatten()
                .all(f32::is_finite)
        );
        assert!(
            actual
                .iter()
                .all(|p| !p.commands.contains("NaN") && !p.commands.contains("inf"))
        );
    }
}
