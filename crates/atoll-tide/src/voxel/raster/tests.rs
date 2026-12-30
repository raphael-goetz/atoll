use super::*;
use crate::voxel::Grid;
use std::f32::consts::TAU;

const CAMERA: Camera = Camera {
    target: [2., 2., 2.],
    centre: [32., 32.],
    scale: 8.,
    yaw: 0.,
    pitch: 0.41,
};

fn cube() -> Model {
    let mut grid = Grid::new([4; 3]);
    for x in 0..4 {
        for y in 0..4 {
            for z in 0..4 {
                grid.set([x, y, z], Block::solid([y as u8 + 1; 6]));
            }
        }
    }
    grid.bake()
}

#[test]
fn a_tall_off_centre_tower_stays_in_frame_after_a_cut_or_turn() {
    let mut grid = Grid::new([50, 40, 50]);
    let stone = Block::solid([1; 6]);
    let occupied = [[2, 0, 0], [5, 39, 49], [47, 13, 48], [48, 0, 1]];
    for cell in occupied {
        grid.set(cell, stone);
    }
    let model = grid.bake();
    for cut in [1, 14, 40] {
        for i in 0..24 {
            let camera = Camera {
                target: [24.5, 17., 24.5],
                yaw: i as f32 * TAU / 24.,
                pitch: 0.3 + i as f32 * 0.04,
                ..CAMERA
            }
            .framed(&model, cut, [4., 5., 106., 75.]);
            let view = Projection::new(camera);
            for [x, y, z] in occupied {
                if y >= i32::from(cut) {
                    continue;
                }
                for corner in 0..8 {
                    let at = [x + (corner & 1), y + (corner >> 1 & 1), z + (corner >> 2)];
                    let p = view.project(at.map(|n| n as f32));
                    // Allow for the projection's 1/256-pixel lattice.
                    assert!((3.8..106.2).contains(&p.x));
                    assert!((4.8..75.2).contains(&p.y));
                }
            }
        }
    }
}

#[test]
fn painted_faces_keep_their_world_axes_through_a_turn() {
    let texture = Texture {
        top: [
            b"abcdefgh",
            b"ijklmnop",
            b"qrstuvwx",
            b"yzABCDEF",
            b"GHIJKLMN",
            b"OPQRSTUV",
            b"WXYZ0123",
            b"456789!?",
        ],
        side: [
            b"01234567",
            b"89abcdef",
            b"ghijklmn",
            b"opqrstuv",
            b"wxyzABCD",
            b"EFGHIJKL",
            b"MNOPQRST",
            b"UVWXYZ!?",
        ],
        accent: [0; 6],
    };
    for step in 0..16 {
        let yaw = step as f32 * TAU / 16.;
        let view = Projection::new(Camera { yaw, ..CAMERA });
        for (dir, &[a, b]) in AXES.iter().enumerate() {
            let Some(plane) = Plane::new(&view, dir, 0.) else {
                continue;
            };
            let mut world = NORMAL[dir].map(|n| n.max(0) as f32);
            world[a] = 0.1875;
            world[b] = 0.6875;
            let point = view.project(world);
            let dx = point.x - view.origin.x - plane.start.x;
            let dy = point.y - view.origin.y - plane.start.y;
            let u = dx * plane.du[0] + dy * plane.du[1];
            let v = dx * plane.dv[0] + dy * plane.dv[1];
            let expected = if dir == TOP {
                texture.top[5][1]
            } else {
                texture.side[2][1]
            };
            assert_eq!(
                plane.texel(&texture, u, v),
                expected,
                "face {dir}, yaw {yaw}"
            );
        }
    }
}

#[test]
fn solid_cube_has_no_cracks_at_any_heading() {
    let model = cube();
    let mut frame = Frame::new(64, 64);
    let mut painter = Renderer::default();
    for step in 0..64 {
        let yaw = step as f32 * TAU / 64.;
        frame.clear(0);
        painter.draw(
            &mut frame,
            &model,
            Camera { yaw, ..CAMERA },
            Style::default(),
        );
        assert_ne!(frame.get(32, 32), 0);
        for y in 0..64 {
            let row = frame.row(y);
            if let Some(first) = row.iter().position(|&i| i > 0) {
                let end = row.iter().rposition(|&i| i > 0).unwrap();
                assert!(!row[first..=end].contains(&0), "yaw {yaw}, row {y}");
            }
        }
    }
}

#[test]
fn cut_and_construction_reveal_the_same_lower_floor() {
    let model = cube();
    let mut frame = Frame::new(64, 64);
    let mut painter = Renderer::default();
    let overhead = Camera {
        pitch: TAU / 4.,
        ..CAMERA
    };
    for cut in 0..=4 {
        for style in [
            Style {
                cut,
                ..Style::default()
            },
            Style {
                built: f32::from(cut),
                ..Style::default()
            },
        ] {
            frame.clear(0);
            painter.draw(&mut frame, &model, overhead, style);
            assert_eq!(frame.get(32, 32), cut);
        }
    }
}

#[test]
fn blocks_in_flight_keep_their_shaded_sides() {
    let mut grid = Grid::new([1, 8, 1]);
    grid.set([0, 0, 0], Block::solid([10; 6]));
    let mut frame = Frame::new(64, 64);
    let camera = Camera {
        target: [0.5, 3.8, 0.5],
        scale: 20.,
        yaw: 0.55,
        ..CAMERA
    };
    let style = Style {
        built: 0.1,
        reveal: Some(crate::voxel::Reveal {
            origin: [0.; 3],
            radius: -1.,
            tint: [1, 2, 3, 4, 5, 6],
        }),
        ..Style::default()
    };
    Renderer::default().draw(&mut frame, &grid.bake(), camera, style);
    let mut shades = [false; 256];
    for y in 0..frame.h() {
        for &ink in frame.row(y).iter() {
            shades[usize::from(ink)] = true;
        }
    }
    assert!(shades[3] && shades[5] && shades[6]);
    assert!(!shades[10]);
}

#[test]
fn a_single_pixel_float_does_not_change_the_shading() {
    let mut grid = Grid::new([2, 2, 2]);
    let stone = Block::solid([1, 2, 3, 4, 5, 6]);
    grid.set([0, 0, 0], stone);
    grid.set([1, 0, 0], stone);
    grid.set([1, 1, 0], stone);
    let model = grid.bake();
    let mut first = Frame::new(64, 64);
    let mut second = Frame::new(64, 64);
    let mut painter = Renderer::default();
    let mut camera = Camera {
        target: [1., 1., 1.],
        yaw: 0.62,
        ..CAMERA
    };
    painter.draw(&mut first, &model, camera, Style::default());
    camera.centre = [31., 33.];
    painter.draw(&mut second, &model, camera, Style::default());
    for y in 0..63 {
        assert_eq!(first.row(y)[1..], second.row(y + 1)[..63]);
    }
}

#[test]
fn cutting_the_source_removes_the_fall_but_preserves_the_wall() {
    let mut grid = Grid::new([1, 2, 2]);
    grid.set([0, 0, 0], Block::solid([1; 6]));
    grid.set([0, 0, 1], Block::water([2; 6]).hanging(2));
    grid.set([0, 1, 1], Block::water([2; 6]));
    let model = grid.bake();
    let camera = Camera {
        target: [0.5, 0.5, 1.],
        pitch: 0.1,
        ..CAMERA
    };
    let mut frame = Frame::new(64, 64);
    let mut painter = Renderer::default();
    for cut in [2, 1] {
        frame.clear(0);
        painter.draw(
            &mut frame,
            &model,
            camera,
            Style {
                cut,
                ..Style::default()
            },
        );
        assert_eq!(frame.get(32, 32), cut);
    }
}

#[test]
fn foreground_can_hide_a_sprite_and_another_sprite_can_cover_it() {
    let model = cube();
    let mut frame = Frame::new(64, 64);
    let mut painter = Renderer::default();
    painter.draw(&mut frame, &model, CAMERA, Style::default());
    let positions = [[2., 2., 1.], [2., 2., 5.]];
    for (i, p) in positions.into_iter().enumerate() {
        let [x, y] = painter.project(p);
        assert_eq!(painter.visible(p), i == 1);
        painter.billboard(&mut frame, p, &[[0, 9, 0]]);
        assert_eq!(frame.get(x, y - 1) == 9, i == 1);
    }
}
