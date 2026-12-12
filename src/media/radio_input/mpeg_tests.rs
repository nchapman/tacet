use super::*;
use bytes::Bytes;
use futures_util::TryStreamExt;

async fn relay(data: &[u8], chunk_size: usize) -> io::Result<Vec<u8>> {
    let chunks = data
        .chunks(chunk_size)
        .map(Bytes::copy_from_slice)
        .collect::<Vec<_>>();
    let response = http::Response::builder()
        .header("content-type", "audio/mpeg")
        .body(reqwest::Body::wrap_stream(stream::iter(
            chunks.into_iter().map(Ok::<_, io::Error>),
        )))
        .unwrap();
    Ok(open(response.into(), Format::Mpeg)
        .await?
        .try_collect::<Vec<_>>()
        .await?
        .concat())
}

fn frame(header: [u8; 4], len: usize) -> Vec<u8> {
    let mut bytes = header.to_vec();
    bytes.resize(len, 0x55);
    bytes
}

#[tokio::test]
async fn wedway_mid_frame_join_preserves_audio_from_verified_boundary() {
    // MPEG-1 Layer III, 44.1 kHz. Padding and bitrate can change per frame.
    let frames = [
        frame([0xff, 0xfb, 0xd2, 0x64], 836),
        frame([0xff, 0xfb, 0x90, 0x64], 417),
        frame([0xff, 0xfb, 0xd0, 0x64], 835),
    ]
    .concat();
    let data = [vec![0x4a; 159], frames.clone()].concat();
    assert_eq!(relay(&data, 3).await.unwrap(), frames);
}

#[tokio::test]
async fn resync_requires_three_compatible_headers_within_one_partial_frame() {
    let header = [0xff, 0xfb, 0xd2, 0x64];
    let frame = frame(header, 836);
    let mut data = [vec![0; 12], frame.repeat(2), header.to_vec()].concat();
    assert!(relay(&data[..data.len() - 1], 31).await.is_err());
    for index in [1, 2] {
        data[12 + 836 + index] ^= 0x04; // mismatched layer or sampling rate
        assert!(relay(&data, 31).await.is_err());
        data[12 + 836 + index] ^= 0x04;
    }
    data.insert(12 + 836, 0); // misplaced successor
    assert!(relay(&data, 31).await.is_err());
    let frames = frame.repeat(3);
    for prefix in [vec![0; 2881], b"ID3\x04\0\0\0\0\0\0junk".to_vec()] {
        assert!(
            relay(&[prefix, frames.clone()].concat(), 4096)
                .await
                .is_err()
        );
    }
    assert_eq!(
        relay(&[b"ID3\x04\0\0\0\0\0\0", header.as_slice()].concat(), 1)
            .await
            .unwrap()
            .len(),
        14
    );
}

#[tokio::test]
async fn resync_uses_version_and_layer_specific_slot_lengths() {
    for (header, len) in [
        ([0xff, 0xff, 0x12, 0], 36),   // MPEG-1 Layer I: 32 kbps, padded
        ([0xff, 0xe5, 0xea, 0], 2881), // MPEG-2.5 Layer II: 160 kbps, 8 kHz, padded
        ([0xff, 0xf3, 0x84, 0], 192),  // MPEG-2 Layer III: 64 kbps, 24 kHz
    ] {
        let frames = frame(header, len).repeat(3);
        let data = [vec![0; len - 1], frames.clone()].concat();
        assert_eq!(relay(&data, 101).await.unwrap(), frames);
    }
}
