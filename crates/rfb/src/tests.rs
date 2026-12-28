#![allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]

use super::*;
use flate2::{Compress, Compression, FlushCompress};

/// The server's side of a 3.8 handshake, for a `width` × `height` screen named "vm".
fn server_hello(width: u16, height: u16) -> Vec<u8> {
    let mut out = b"RFB 003.008\n".to_vec();
    out.extend_from_slice(&[1, 1]); // one security type: None
    out.extend_from_slice(&0_u32.to_be_bytes()); // security result: OK
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
    out.extend_from_slice(&2_u32.to_be_bytes());
    out.extend_from_slice(b"vm");
    out
}

fn ready(width: u16, height: u16) -> Client {
    let mut client = Client::new();
    client.feed(&server_hello(width, height)).unwrap();
    assert!(client.ready());
    client.take_output();
    client.take_events();
    client
}

fn update(rects: &[Vec<u8>]) -> Vec<u8> {
    let mut out = vec![0, 0];
    out.extend_from_slice(&(rects.len() as u16).to_be_bytes());
    for rect in rects {
        out.extend_from_slice(rect);
    }
    out
}

fn header(x: u16, y: u16, w: u16, h: u16, encoding: i32) -> Vec<u8> {
    let mut out = Vec::new();
    for n in [x, y, w, h] {
        out.extend_from_slice(&n.to_be_bytes());
    }
    out.extend_from_slice(&encoding.to_be_bytes());
    out
}

/// A pixel as the client asked for it: blue, green, red, unused.
fn px(r: u8, g: u8, b: u8) -> [u8; 4] {
    [b, g, r, 0]
}

fn pixel_at(client: &Client, x: u32, y: u32) -> [u8; 4] {
    let at = ((y * client.size().0 + x) * 4) as usize;
    client.framebuffer()[at..at + 4].try_into().unwrap()
}

#[test]
fn the_handshake_asks_for_true_colour_and_the_encodings_it_reads() {
    let mut client = Client::new();
    client.feed(&server_hello(640, 480)).unwrap();
    let out = client.take_output();
    assert!(out.starts_with(b"RFB 003.008\n"));
    let rest = &out[12..];
    assert_eq!(&rest[..2], &[1, 1], "None, then a shared ClientInit");
    let rest = &rest[2..];
    assert_eq!(rest[0], 0, "SetPixelFormat");
    assert_eq!(&rest[4..8], &[32, 24, 0, 1]);
    let rest = &rest[20..];
    assert_eq!(&rest[..4], &[2, 0, 0, 8], "SetEncodings, eight of them");
    assert_eq!(rest[4..8], RAW.to_be_bytes(), "uncompressed first");
    let rest = &rest[4 + 8 * 4..];
    assert_eq!(rest, &[3, 0, 0, 0, 0, 0, 2, 128, 1, 224], "a full update");
    assert_eq!(
        client.take_events(),
        vec![Event::Ready {
            width: 640,
            height: 480,
            name: "vm".into()
        }]
    );
    assert_eq!(client.framebuffer().len(), 640 * 480 * 4);
}

#[test]
fn older_servers_and_refusals_are_handled() {
    let mut client = Client::new();
    let mut hello = b"RFB 003.003\n".to_vec();
    hello.extend_from_slice(&1_u32.to_be_bytes());
    client.feed(&hello).unwrap();
    assert_eq!(client.take_output(), b"RFB 003.003\n\x01");

    let mut client = Client::new();
    client.feed(b"RFB 003.008\n\x01\x02").unwrap_err();
    assert_eq!(client.feed(b"").unwrap_err(), RfbError::Security);

    let mut client = Client::new();
    let mut refusal = b"RFB 003.008\n\x00".to_vec();
    refusal.extend_from_slice(&4_u32.to_be_bytes());
    refusal.extend_from_slice(b"busy");
    assert_eq!(
        client.feed(&refusal).unwrap_err(),
        RfbError::Refused("busy".into())
    );

    let mut client = Client::new();
    assert!(matches!(
        client.feed(b"HTTP/1.1 200").unwrap_err(),
        RfbError::NotVnc(_)
    ));
}

#[test]
fn raw_rows_split_anywhere_are_drawn_whole() {
    let pixels: Vec<[u8; 3]> = (0..12_u8).map(|n| [n, n + 100, 200 - n]).collect();
    let mut raw = header(1, 1, 3, 4, RAW);
    for [r, g, b] in &pixels {
        raw.extend_from_slice(&px(*r, *g, *b));
    }
    let bytes = update(&[raw]);
    for size in 1..bytes.len() {
        let mut client = ready(5, 6);
        for piece in bytes.chunks(size) {
            client.feed(piece).unwrap();
        }
        for (n, [r, g, b]) in (0_u32..).zip(&pixels) {
            assert_eq!(
                pixel_at(&client, 1 + n % 3, 1 + n / 3),
                [*r, *g, *b, 255],
                "pixel {n} in pieces of {size}"
            );
        }
        assert_eq!(pixel_at(&client, 0, 1), [0, 0, 0, 255], "outside it");
        assert_eq!(pixel_at(&client, 4, 4), [0, 0, 0, 255], "outside it");
        assert_eq!(client.take_events().len(), 1);
    }
}

#[test]
fn a_size_is_asked_for_and_followed() {
    let mut client = ready(8, 4);
    assert!(!client.request_size(16, 9), "the server hasn't offered it");
    let extended = |x, y, w, h| {
        let mut rect = header(x, y, w, h, EXTENDED_DESKTOP_SIZE);
        rect.extend_from_slice(&[1, 0, 0, 0]);
        rect.extend_from_slice(&[0; 16]);
        update(&[rect])
    };
    client.feed(&extended(0, 0, 8, 4)).unwrap();
    assert_eq!(client.take_events(), [Event::Resizable]);
    client.take_output();
    assert!(client.request_size(16, 9));
    assert_eq!(client.take_output().len(), 24);
    assert!(!client.request_size(0, 9), "nothing to show");
    assert!(!client.request_size(70_000, 9), "past the protocol");
    // QEMU passes it on, then the guest follows.
    client.feed(&extended(1, 4, 8, 4)).unwrap();
    assert_eq!(client.take_events(), []);
    client.feed(&extended(0, 0, 16, 9)).unwrap();
    assert_eq!(
        client.take_events(),
        [Event::Resized {
            width: 16,
            height: 9
        }]
    );
    client.feed(&extended(1, 3, 16, 9)).unwrap();
    assert_eq!(client.take_events(), [Event::SizeRefused(3)]);
    assert!(client.feed(&extended(0, 0, u16::MAX, u16::MAX)).is_err());
}

#[test]
fn raw_and_copyrect_draw_and_ask_for_more() {
    let mut client = ready(4, 4);
    let mut raw = header(1, 1, 2, 1, RAW);
    raw.extend_from_slice(&px(10, 20, 30));
    raw.extend_from_slice(&px(40, 50, 60));
    let mut copy = header(0, 3, 2, 1, COPY_RECT);
    copy.extend_from_slice(&[0, 0, 0, 1]);
    client.feed(&update(&[raw, copy])).unwrap();
    assert_eq!(pixel_at(&client, 1, 1), [10, 20, 30, 255]);
    assert_eq!(pixel_at(&client, 2, 1), [40, 50, 60, 255]);
    assert_eq!(pixel_at(&client, 0, 3), [0, 0, 0, 255]);
    assert_eq!(pixel_at(&client, 1, 3), [10, 20, 30, 255]);
    assert_eq!(
        client.take_events(),
        vec![
            Event::Damage(Rect {
                x: 1,
                y: 1,
                width: 2,
                height: 1
            }),
            Event::Damage(Rect {
                x: 0,
                y: 3,
                width: 2,
                height: 1
            }),
        ]
    );
    assert_eq!(client.take_output(), [3, 1, 0, 0, 0, 0, 0, 4, 0, 4]);
}

#[test]
fn hextile_fills_tiles_and_subrectangles() {
    let mut client = ready(20, 4);
    let mut rect = header(0, 0, 20, 4, HEXTILE);
    // Tile one: background red, one subrectangle in the foreground green at 1,1 2×2.
    rect.push(2 | 4 | 8);
    rect.extend_from_slice(&px(255, 0, 0));
    rect.extend_from_slice(&px(0, 255, 0));
    rect.extend_from_slice(&[1, 0x11, 0x11]);
    // Tile two (4 wide): the same background, carried over.
    rect.push(0);
    client.feed(&update(&[rect])).unwrap();
    assert_eq!(pixel_at(&client, 0, 0), [255, 0, 0, 255]);
    assert_eq!(pixel_at(&client, 1, 1), [0, 255, 0, 255]);
    assert_eq!(pixel_at(&client, 2, 2), [0, 255, 0, 255]);
    assert_eq!(pixel_at(&client, 3, 3), [255, 0, 0, 255]);
    assert_eq!(pixel_at(&client, 19, 3), [255, 0, 0, 255]);
}

fn zrle_rect(rect: Vec<u8>, compress: &mut Compress, tiles: &[u8]) -> Vec<u8> {
    let mut data = Vec::with_capacity(tiles.len() + 64);
    compress
        .compress_vec(tiles, &mut data, FlushCompress::Sync)
        .unwrap();
    let mut out = rect;
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(&data);
    out
}

#[test]
fn zrle_reads_every_tile_kind_across_one_zlib_stream() {
    let mut client = ready(70, 2);
    let mut compress = Compress::new(Compression::default(), true);
    // Two tiles across: 64×2, then 6×2.
    let mut tiles = vec![1, 1, 2, 3]; // solid: R1 G2 B3 (bytes B, G, R)
    tiles.extend_from_slice(&[2, 0, 0, 9, 0, 9, 0]); // palette of two: red 9, green 9
    tiles.extend_from_slice(&[0b1010_1000, 0b0101_0100]); // rows: 101010, 010101
    let rect = zrle_rect(header(0, 0, 70, 2, ZRLE), &mut compress, &tiles);
    client.feed(&update(&[rect])).unwrap();
    assert_eq!(pixel_at(&client, 0, 0), [3, 2, 1, 255]);
    assert_eq!(pixel_at(&client, 63, 1), [3, 2, 1, 255]);
    assert_eq!(pixel_at(&client, 64, 0), [0, 9, 0, 255]);
    assert_eq!(pixel_at(&client, 65, 0), [9, 0, 0, 255]);
    assert_eq!(pixel_at(&client, 64, 1), [9, 0, 0, 255]);

    // The stream goes on: plain RLE, then palette RLE, then raw.
    let mut tiles = vec![128, 0, 0, 7, 255, 0]; // run of 1+255+0 = 256, then 4 left
    tiles.extend_from_slice(&[0, 0, 8, 3]); // run of 4
    let rect = zrle_rect(header(0, 0, 65, 4, ZRLE), &mut compress, &[]);
    assert!(client.feed(&update(&[rect])).is_err(), "past the screen");

    let mut client = ready(16, 2);
    let mut compress = Compress::new(Compression::default(), true);
    let mut tiles = vec![128, 0, 0, 7, 29]; // 30 of red 7
    tiles.extend_from_slice(&[0, 0, 8, 1]); // 2 of red 8
    let rect = zrle_rect(header(0, 0, 16, 2, ZRLE), &mut compress, &tiles);
    client.feed(&update(&[rect])).unwrap();
    assert_eq!(pixel_at(&client, 13, 1), [7, 0, 0, 255]);
    assert_eq!(pixel_at(&client, 14, 1), [8, 0, 0, 255]);

    let mut tiles = vec![130, 0, 0, 1, 0, 0, 2]; // palette RLE of two
    tiles.extend_from_slice(&[0x80, 20, 1, 0x80, 9]); // 21 of 1, 1 of 2, 10 of 2
    let rect = zrle_rect(header(0, 0, 16, 2, ZRLE), &mut compress, &tiles);
    client.feed(&update(&[rect])).unwrap();
    assert_eq!(pixel_at(&client, 4, 1), [1, 0, 0, 255]);
    assert_eq!(pixel_at(&client, 5, 1), [2, 0, 0, 255]);

    let mut tiles = vec![0];
    for n in 0..32_u8 {
        tiles.extend_from_slice(&[n, 0, 0]);
    }
    let rect = zrle_rect(header(0, 0, 16, 2, ZRLE), &mut compress, &tiles);
    client.feed(&update(&[rect])).unwrap();
    assert_eq!(pixel_at(&client, 15, 1), [0, 0, 31, 255]);
}

#[test]
fn zrle_runs_past_their_tile_are_refused() {
    let mut client = ready(4, 1);
    let mut compress = Compress::new(Compression::default(), true);
    let rect = zrle_rect(header(0, 0, 4, 1, ZRLE), &mut compress, &[128, 0, 0, 1, 9]);
    assert!(client.feed(&update(&[rect])).is_err());
}

#[test]
fn the_pointer_shape_desktop_size_and_extended_keys_come_through() {
    let mut client = ready(8, 8);
    let mut cursor = header(1, 0, 2, 1, CURSOR);
    cursor.extend_from_slice(&px(255, 255, 255));
    cursor.extend_from_slice(&px(0, 0, 0));
    cursor.push(0b1000_0000);
    let size = header(0, 0, 32, 16, DESKTOP_SIZE);
    let keys = header(0, 0, 0, 0, QEMU_EXTENDED_KEY);
    assert!(!client.key(0x1e, true), "not before the server takes them");
    client.feed(&update(&[cursor, size, keys])).unwrap();
    let events = client.take_events();
    assert_eq!(
        events[0],
        Event::Cursor(Cursor {
            width: 2,
            height: 1,
            hot_x: 1,
            hot_y: 0,
            rgba: vec![255, 255, 255, 255, 0, 0, 0, 0]
        })
    );
    assert_eq!(
        events[1],
        Event::Resized {
            width: 32,
            height: 16
        }
    );
    assert_eq!(events[2], Event::ExtendedKeys);
    assert_eq!(client.size(), (32, 16));
    assert_eq!(client.framebuffer().len(), 32 * 16 * 4);
    client.take_output();
    assert!(client.key(0x1e, true));
    assert!(client.pointer(0b1001, 40, 3));
    assert_eq!(
        client.take_output(),
        [255, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0x1e, 5, 9, 0, 31, 0, 3]
    );
}

#[test]
fn bells_cut_text_and_colour_maps_are_read_past() {
    let mut client = ready(2, 2);
    let mut data = vec![2, 1, 0, 0, 1, 0, 1];
    data.extend_from_slice(&[0; 6]);
    data.extend_from_slice(&[3, 0, 0, 0]);
    data.extend_from_slice(&3_u32.to_be_bytes());
    data.extend_from_slice(b"h\xe9y");
    data.push(2);
    client.feed(&data).unwrap();
    assert_eq!(
        client.take_events(),
        vec![Event::Bell, Event::CutText("héy".into()), Event::Bell]
    );
}

#[test]
fn a_huge_cut_text_is_kept_only_in_part() {
    let mut client = ready(2, 2);
    let length = MAX_CUT_TEXT + 10;
    let mut data = vec![3, 0, 0, 0];
    data.extend_from_slice(&(length as u32).to_be_bytes());
    client.feed(&data).unwrap();
    let mut left = length;
    while left > 0 {
        let piece = left.min(4096);
        client.feed(&vec![b'a'; piece]).unwrap();
        left -= piece;
    }
    let events = client.take_events();
    let Event::CutText(text) = &events[0] else {
        panic!("{events:?}");
    };
    assert_eq!(text.len(), MAX_CUT_TEXT);
}

#[test]
fn bytes_fed_one_at_a_time_give_the_same_screen() {
    let mut whole = Client::new();
    let mut piecewise = Client::new();
    let mut stream = server_hello(20, 4);
    let mut rect = header(0, 0, 20, 4, HEXTILE);
    rect.extend_from_slice(&[2 | 8 | 16]);
    rect.extend_from_slice(&px(1, 2, 3));
    rect.push(1);
    rect.extend_from_slice(&px(9, 9, 9));
    rect.extend_from_slice(&[0x22, 0x10]);
    rect.push(1);
    for _ in 0..4 * 4 {
        rect.extend_from_slice(&px(4, 5, 6));
    }
    let mut raw = header(3, 3, 2, 1, RAW);
    raw.extend_from_slice(&px(7, 7, 7));
    raw.extend_from_slice(&px(8, 8, 8));
    let mut compress = Compress::new(Compression::default(), true);
    let zrle = zrle_rect(header(10, 0, 3, 2, ZRLE), &mut compress, &[1, 5, 5, 5]);
    stream.extend_from_slice(&update(&[rect, raw, zrle]));
    whole.feed(&stream).unwrap();
    for byte in &stream {
        piecewise.feed(std::slice::from_ref(byte)).unwrap();
    }
    assert_eq!(whole.framebuffer(), piecewise.framebuffer());
    assert_eq!(whole.take_events(), piecewise.take_events());
    assert_eq!(whole.take_output(), piecewise.take_output());
    assert_eq!(pixel_at(&whole, 2, 2), [9, 9, 9, 255]);
    assert_eq!(pixel_at(&whole, 17, 3), [4, 5, 6, 255]);
    assert_eq!(pixel_at(&whole, 4, 3), [8, 8, 8, 255]);
    assert_eq!(pixel_at(&whole, 12, 1), [5, 5, 5, 255]);
}

#[test]
fn hostile_sizes_are_refused_before_anything_is_allocated() {
    let mut client = Client::new();
    assert!(client.feed(&server_hello(u16::MAX, u16::MAX)).is_err());

    for rect in [
        header(0, 0, 9, 1, RAW),
        header(u16::MAX, 0, 1, 1, HEXTILE),
        header(0, 0, 1000, 1000, CURSOR),
        header(0, 0, 60_000, 60_000, DESKTOP_SIZE),
        header(0, 0, 1, 1, 7),
    ] {
        let mut client = ready(8, 8);
        assert!(client.feed(&update(&[rect])).is_err());
        assert!(client.feed(&[]).is_err(), "the session stays over");
    }
    let mut client = ready(8, 8);
    let mut zrle = header(0, 0, 1, 1, ZRLE);
    zrle.extend_from_slice(&u32::MAX.to_be_bytes());
    assert!(client.feed(&update(&[zrle])).is_err());

    let mut client = ready(8, 8);
    let mut copy = header(0, 0, 4, 4, COPY_RECT);
    copy.extend_from_slice(&[0, 6, 0, 0]);
    assert!(client.feed(&update(&[copy])).is_err());
}

#[test]
fn a_zlib_bomb_is_refused() {
    let mut client = ready(64, 64);
    let mut compress = Compress::new(Compression::best(), true);
    let rect = zrle_rect(
        header(0, 0, 64, 64, ZRLE),
        &mut compress,
        &vec![0; 64 << 20],
    );
    assert!(client.feed(&update(&[rect])).is_err());
}

/// A small, deterministic random source for the fuzz test.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn byte(&mut self) -> u8 {
        self.next() as u8
    }
}

#[test]
fn random_bytes_never_panic() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for round in 0..3000 {
        let mut client = ready(32, 32);
        let mut data = Vec::new();
        // Mostly well-formed headers with hostile bodies, so the decoders are reached.
        let rects = rng.byte() % 4;
        data.extend_from_slice(&[0, 0, 0, rects]);
        for _ in 0..rects {
            let encoding = [RAW, COPY_RECT, HEXTILE, ZRLE, CURSOR, DESKTOP_SIZE][round % 6];
            let side = |rng: &mut Rng| u16::from(rng.byte() % 40);
            data.extend_from_slice(&header(
                side(&mut rng),
                side(&mut rng),
                side(&mut rng),
                side(&mut rng),
                encoding,
            ));
            if encoding == ZRLE {
                let mut compress = Compress::new(Compression::fast(), true);
                let body: Vec<u8> = (0..rng.byte()).map(|_| rng.byte()).collect();
                let mut packed = Vec::with_capacity(body.len() + 64);
                compress
                    .compress_vec(&body, &mut packed, FlushCompress::Sync)
                    .unwrap();
                data.extend_from_slice(&(packed.len() as u32).to_be_bytes());
                data.extend_from_slice(&packed);
            }
            let len = usize::from(rng.byte()) * 8;
            data.extend((0..len).map(|_| rng.byte()));
        }
        let len = usize::from(rng.byte());
        data.extend((0..len).map(|_| rng.byte()));
        for piece in data.chunks(usize::from(rng.byte() % 64) + 1) {
            if client.feed(piece).is_err() {
                break;
            }
        }
        client.take_events();
        let _ = client.pointer(rng.byte(), 1000, 1000);
    }
    for _ in 0..2000 {
        let mut client = Client::new();
        let mut data = b"RFB 003.008\n".to_vec();
        data.extend((0..rng.byte()).map(|_| rng.byte()));
        let _ = client.feed(&data);
    }
}

// Property tests (M9.6), beside the fixed-sequence ones above.

fn any_rect() -> impl proptest::strategy::Strategy<Value = Vec<u8>> {
    use proptest::prelude::*;
    (
        prop_oneof![
            Just(RAW),
            Just(COPY_RECT),
            Just(HEXTILE),
            Just(ZRLE),
            Just(CURSOR),
            Just(DESKTOP_SIZE),
            any::<i32>(),
        ],
        // Mostly on screen, sometimes anywhere, including past the edges.
        prop_oneof![3 => (0_u16..40, 0_u16..40, 0_u16..40, 0_u16..40), 1 => any::<(u16, u16, u16, u16)>()],
        proptest::collection::vec(any::<u8>(), 0..300),
        any::<bool>(),
    )
        .prop_map(|(encoding, (x, y, w, h), body, packed)| {
            let mut rect = header(x, y, w, h, encoding);
            if encoding == ZRLE && packed {
                let mut compress = Compress::new(Compression::fast(), true);
                let mut out = Vec::with_capacity(body.len() + 64);
                if compress
                    .compress_vec(&body, &mut out, FlushCompress::Sync)
                    .is_ok()
                {
                    rect.extend_from_slice(&(out.len() as u32).to_be_bytes());
                    rect.extend_from_slice(&out);
                }
            } else {
                rect.extend_from_slice(&body);
            }
            rect
        })
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(1500))]

    #[test]
    fn any_updates_are_drawn_or_refused(
        rects in proptest::collection::vec(any_rect(), 0..5),
        tail in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..64),
        chunk in 1_usize..80,
    ) {
        let mut client = ready(32, 32);
        let mut data = update(&rects);
        data.extend_from_slice(&tail);
        for piece in data.chunks(chunk) {
            if client.feed(piece).is_err() {
                break;
            }
        }
        client.take_events();
        let (width, height) = client.size();
        proptest::prop_assert_eq!(
            client.framebuffer().len() as u64,
            u64::from(width) * u64::from(height) * 4
        );
        let _ = client.pointer(7, u32::MAX, u32::MAX);
        let _ = client.key(u32::MAX, true);
    }

    #[test]
    fn any_handshake_bytes_are_read_or_refused(
        version in proptest::prop_oneof![
            proptest::strategy::Just(b"RFB 003.008\n".to_vec()),
            proptest::strategy::Just(b"RFB 003.003\n".to_vec()),
            proptest::collection::vec(proptest::prelude::any::<u8>(), 12),
        ],
        rest in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..200),
        chunk in 1_usize..40,
    ) {
        let mut client = Client::new();
        for piece in version.iter().chain(rest.iter()).copied().collect::<Vec<_>>().chunks(chunk) {
            if client.feed(piece).is_err() {
                break;
            }
        }
        let _ = client.take_output();
        let _ = client.take_events();
    }
}
