use super::*;

#[test]
fn bgr_rows_ignore_padding_and_invert_vertical_order() {
    let mut bmp = vec![0; 54];
    bmp[..2].copy_from_slice(b"BM");
    bmp[10] = 54;
    bmp[14] = 40;
    bmp[18] = 2;
    bmp[22] = 2;
    bmp[26] = 1;
    bmp[28] = 24;
    bmp.extend_from_slice(&[1, 2, 3, 4, 5, 6, 9, 9, 7, 8, 9, 10, 11, 12, 9, 9]);
    let frame = bitmap(bmp.as_slice()).unwrap();
    assert_eq!(
        frame.rgba8.as_slice(),
        &[9, 8, 7, 255, 12, 11, 10, 255, 3, 2, 1, 255, 6, 5, 4, 255]
    );
    bmp.pop();
    assert!(bitmap(bmp.as_slice()).is_err());
}

#[test]
fn signed_blit_clips_both_rectangles_before_copying() {
    let src = TextureFrame::from_vec(3, 1, vec![1, 0, 0, 255, 2, 0, 0, 255, 3, 0, 0, 255]).unwrap();
    let mut pixels = BLACK.repeat(3);
    blit(&mut pixels, 3, [-1, 0], &src, rect(&src), false);
    assert_eq!([pixels[0], pixels[4], pixels[8]], [2, 3, 0]);
    blit(&mut pixels, 3, [0, 0], &src, RectI::new(-1, 0, 3, 1), false);
    assert_eq!([pixels[0], pixels[4], pixels[8]], [2, 1, 2]);
}

#[test]
fn actor_uses_center_and_sheet_cell_without_mutating_base() {
    let mut planes = Planes::new(Extent {
        width: 3,
        height: 1,
    });
    let background = solid(3, 1, BLACK);
    planes.pending = Some(background.clone());
    #[cfg(not(target_arch = "wasm32"))]
    {
        planes.pending_plan = Some(gpu::Plan::background(&background).bind(&background));
    }
    planes.actors[2] = Some(Actor {
        name: b"actor.bmp".to_vec(),
        body: solid(2, 1, [40, 0, 0, 255]),
        face: Some((solid(5, 2, [0, 50, 0, 255]), RectI::new(1, 0, 1, 1))),
    });
    assert!(planes.place(2, 10, 2, 0).is_err());
    assert_eq!(planes.layer(1).unwrap(), &background);
    planes.place(2, 9, 2, 0).unwrap();
    #[cfg(not(target_arch = "wasm32"))]
    assert_eq!(
        planes
            .pending_plan
            .as_ref()
            .unwrap()
            .plan(planes.layer(1).unwrap())
            .unwrap()
            .sprite_count(),
        3
    );
    assert_eq!(
        planes.layer(1).unwrap().rgba8.as_slice(),
        &[0, 0, 0, 255, 40, 0, 0, 255, 0, 50, 0, 255]
    );
    assert_eq!(background.rgba8.as_slice(), BLACK.repeat(3));
}

#[test]
fn e1_notice_samples_whole_degrees_and_expires() {
    assert_eq!(Notice::opacity(0), Some(0));
    assert_eq!(Notice::opacity(2_999_999), Some(0));
    assert_eq!(Notice::opacity(200_000_000), Some(254));
    assert_eq!(Notice::opacity(400_000_000), None);
    let sheet = solid(600, 62, [255; 4]);
    let source = BLACK.repeat(800 * 600);
    let pixels = Notice::composite(&sheet, &source, 128);
    let at = (400 * 800 + 728) * 4;
    assert_eq!(pixels[at - 4], 0);
    assert_eq!(pixels[at], 191);
    assert_eq!(pixels[at + 64 * 4], 0);
    assert_eq!(source[at], 0);
}

#[test]
fn e2_empty_source_keeps_front_and_timing_but_corrupt_entries_fail() {
    let root = std::env::temp_dir().join(format!("ig-empty-source-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let mut pack = vec![0; 68];
    pack[..8].copy_from_slice(b"PACKDAT.");
    pack[8] = 1;
    pack[12] = 1;
    pack[16..23].copy_from_slice(b"bad.bmp");
    pack[48] = 64;
    pack[56] = 4;
    pack[60] = 4;
    for bank in ["bmp.dat", "chara.dat"] {
        std::fs::write(root.join(bank), &pack).unwrap();
    }
    let mut renderer = Renderer::new(&root, Dialect::E2).unwrap();
    let background = |name| Command::Background {
        layer: 1,
        framed: false,
        name,
    };
    let present = Command::Present {
        effect: 39,
        duration: 500,
    };
    renderer.planes.front = solid(WIDTH, HEIGHT, [12, 34, 56, 255]);
    assert!(renderer.layers(present).is_err());
    assert!(renderer.layers(background(b"bad.bmp")).is_err());
    renderer.layers(background(b"absent.bmp")).unwrap();
    assert!(renderer.layers(present).unwrap().is_none());
    assert_eq!(renderer.transition_duration(), Some(500));
    assert_eq!(&renderer.transition(250).unwrap()[..4], &[12, 34, 56, 255]);
    assert_eq!(&renderer.transition(500).unwrap()[..4], &[12, 34, 56, 255]);
    assert_eq!(renderer.transition_duration(), None);
    renderer
        .layers(Command::Fill {
            layer: 1,
            color: 0x123456,
        })
        .unwrap();
    let place = Command::Place {
        layer: 6,
        cell: 1,
        center: 400,
        top: 0,
    };
    assert!(renderer.layers(place).is_err());
    renderer
        .layers(Command::Character {
            layer: 6,
            name: b"absent.bmp",
        })
        .unwrap();
    renderer.layers(place).unwrap();
    assert_eq!(
        &renderer.planes.layer(1).unwrap().rgba8.as_slice()[..4],
        &[18, 52, 86, 255]
    );
    drop(renderer);
    std::fs::remove_dir_all(root).unwrap();
}
