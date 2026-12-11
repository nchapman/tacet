use super::*;

#[test]
fn adts_requires_complete_frames_and_strips_a_leading_timestamp() {
    let frame = [0xff, 0xf1, 0x50, 0x80, 0x01, 0x1f, 0xfc, 0x00];
    let mut bytes = b"ID3\x04\x00\x00\x00\x00\x00\x04time".to_vec();
    bytes.extend_from_slice(&frame);
    bytes.extend_from_slice(&frame);
    let (format, payload) = validate(bytes.clone().into()).unwrap();
    assert!(format == Format::Adts);
    assert_eq!(payload.as_ref(), frame.repeat(2));
    assert!(validate(bytes[..bytes.len() - 1].to_vec().into()).is_err());
    assert!(validate(Bytes::from_static(b"ID3\x04\x00\x00\x01\x00\x00\x00")).is_err());
    assert!(validate(Bytes::from_static(b"#EXTM3U\nnot a segment")).is_err());
}

fn packet(pid: u16, body: &[u8]) -> [u8; TS_PACKET] {
    let [hi, lo] = pid.to_be_bytes();
    let mut packet = [0xff; TS_PACKET];
    packet[..4].copy_from_slice(&[0x47, 0x40 | hi, lo, 0x10]);
    packet[4..4 + body.len()].copy_from_slice(body);
    packet
}

fn table(pid: u16, mut section: Vec<u8>) -> [u8; TS_PACKET] {
    let len = section.len() + 1;
    section[2] = u8::try_from(len).unwrap();
    let crc = crc32_mpeg(&section);
    let mut payload = vec![0];
    payload.extend(section);
    payload.extend(crc.to_be_bytes());
    packet(pid, &payload)
}

fn adapted_packet(pid: u16, payload: &[u8]) -> [u8; TS_PACKET] {
    let mut packet = packet(pid, &[]);
    packet[3] = 0x30;
    packet[4] = u8::try_from(183 - payload.len()).unwrap();
    packet[5] = 0;
    packet[TS_PACKET - payload.len()..].copy_from_slice(payload);
    packet
}

const ADTS: &[u8] = &[0xff, 0xf1, 0x50, 0x80, 0x01, 0x1f, 0xfc, 0x00];
const TIMED_ID3: &[u8] = b"\x15\xe1\x01\xf0\x0f\x26\x0d\xff\xffID3 \xffID3 \x00\x0f";

fn transport_stream(audio_type: u8, extra_stream: &[u8], frame: &[u8]) -> Vec<u8> {
    let pat = table(0, vec![0, 0xb0, 0, 0, 1, 0xc1, 0, 0, 0, 1, 0xf0, 0]);
    let mut pmt = vec![
        2, 0xb0, 0, 0, 1, 0xc1, 0, 0, 0xe1, 0, 0xf0, 0, audio_type, 0xe1, 0, 0xf0, 0,
    ];
    pmt.extend(extra_stream);
    let size = u16::try_from(3 + frame.len()).unwrap().to_be_bytes();
    let mut pes = [0, 0, 1, 0xc0, size[0], size[1], 0x80, 0, 0].to_vec();
    pes.extend_from_slice(frame);
    [pat, table(0x1000, pmt), adapted_packet(0x100, &pes)].concat()
}

#[test]
fn transport_stream_requires_one_clear_adts_aac_program() {
    let mut simple = transport_stream(0x0f, &[], ADTS);
    let (format, bytes) = validate(simple.clone().into()).unwrap();
    assert!(format == Format::TransportStream);
    assert_eq!(bytes.as_ref(), simple);
    for stream_type in [0x03, 0x04, 0x11, 0x1b] {
        assert!(validate(transport_stream(stream_type, &[], ADTS).into()).is_err());
    }
    assert!(validate(transport_stream(0x0f, &[0x1b, 0xe1, 1, 0xf0, 0], ADTS).into()).is_err());
    assert!(validate(transport_stream(0x0f, &[], b"not AAC").into()).is_err());
    assert!(validate(transport_stream(0x0f, &[], &ADTS[..7]).into()).is_err());
    simple[TS_PACKET * 2 + 3] |= 0xc0;
    assert!(validate(simple.into()).is_err());
}

#[test]
fn france_info_transport_stream_accepts_early_aac_and_declared_timed_id3() {
    // Real PSI sections (including CRC), but synthetic audio and metadata.
    // The first AAC PES precedes the PAT and PMT in the captured segment.
    let pat = packet(
        0,
        b"\x00\x00\xb0\x0d\x00\x01\xc1\x00\x00\x00\x01\xf0\x00\x2a\xb1\x04\xb2",
    );
    let pmt = packet(
        0x1000,
        b"\x00\x02\xb0\x26\x00\x01\xc1\x00\x00\xe1\x00\xf0\x00\x0f\xe1\x00\xf0\x00\
          \x15\xe1\x01\xf0\x0f\x26\x0d\xff\xffID3 \xffID3 \x00\x0f\xba\x40\x0f\xfe",
    );
    assert_eq!(read_pat(psi(&pat[4..], true, 0).unwrap()), Some((1, 4096)));
    let audio = transport_stream(0x0f, &[], ADTS)[2 * TS_PACKET..]
        .try_into()
        .unwrap();
    let metadata = adapted_packet(
        0x101,
        b"\x00\x00\x01\xbd\x00\x0d\x84\x00\x00ID3\x03\x00\x00\x00\x00\x00\x00",
    );
    let fixture = [audio, pat, pmt, metadata].concat();
    let (format, validated) = validate(fixture.clone().into()).unwrap();
    assert!(format == Format::TransportStream);
    assert_eq!(validated.as_ref(), fixture);
    // Early PES payload still goes through AAC validation.
    let mut fixture = fixture;
    fixture[TS_PACKET - ADTS.len()] = 0;
    assert!(validate(fixture.into()).is_err());
}

#[test]
fn bbc_radio_1_transport_stream_accepts_aac_maximum_bitrate_descriptor() {
    // Captured PAT/PMT (including CRC): program 0x4157, PMT PID 0x20,
    // AAC/PCR PID 0x22. The PMT's only descriptor is the AAC ES's
    // maximum_bitrate_descriptor (0x0e, length 3, 96 kbps).
    let pat = adapted_packet(
        0,
        b"\x00\x00\xb0\x0d\x41\x57\xc1\x00\x00\x41\x57\xe0\x20\x9d\xe6\x30\x91",
    );
    let pmt = adapted_packet(
        0x20,
        b"\x00\x02\xb0\x17\x41\x57\xc1\x00\x00\xe0\x22\xf0\x00\x0f\xe0\x22\xf0\x05\
          \x0e\x03\xc0\x00\xf0\x6a\xf0\x2a\x8f",
    );
    // A synthetic bounded audio PES with PTS and data_alignment_indicator,
    // as in the capture. No broadcast audio is included.
    let mut pes = b"\x00\x00\x01\xc0\x00\x10\x84\x80\x05\x21\x00\x01\x00\x01".to_vec();
    pes.extend_from_slice(ADTS);
    let fixture = [pat, pmt, adapted_packet(0x22, &pes)].concat();
    let (format, bytes) = validate(fixture.clone().into()).unwrap();
    assert!(format == Format::TransportStream);
    assert_eq!(bytes.as_ref(), fixture);
}

#[test]
fn aac_descriptors_reject_malformed_bitrate_and_unrelated_descriptors() {
    for descriptor in [
        &[0x0e, 0x03, 0xc0, 0x00][..],   // truncated
        &[0x0e, 0x02, 0xc0, 0x00],       // wrong length
        &[0x0e, 0x03, 0x80, 0x00, 0xf0], // wrong reserved bits
        &[0x09, 0x04, 0, 0, 0xe1, 1],    // conditional access
        &[0xff, 0x03, 0xc0, 0x00, 0xf0], // unknown descriptor
    ] {
        assert!(!audio_descriptors(descriptor), "accepted {descriptor:02x?}");
    }
}

#[test]
fn transport_stream_does_not_accept_arbitrary_metadata_or_extra_pids() {
    for extra_stream in [
        &[0x0f, 0xe1, 1, 0xf0, 0][..], // second AAC
        &[0x15, 0xe1, 1, 0xf0, 0],     // no ID3 descriptor
        &[0x06, 0xe1, 1, 0xf0, 0],     // arbitrary private data
        &[TIMED_ID3, TIMED_ID3].concat(),
    ] {
        assert!(validate(transport_stream(0x0f, extra_stream, ADTS).into()).is_err());
    }
    for (index, value) in [(2, 0), (7, 0), (9, b'X')] {
        let mut invalid_id3 = TIMED_ID3.to_vec();
        invalid_id3[index] = value;
        assert!(validate(transport_stream(0x0f, &invalid_id3, ADTS).into()).is_err());
    }
    let mut bytes = transport_stream(0x0f, TIMED_ID3, ADTS);
    let mut undeclared = bytes.clone();
    undeclared.extend(packet(0x102, b"undeclared"));
    assert!(validate(undeclared.into()).is_err());
    let mut changed_id3 = TIMED_ID3.to_vec();
    changed_id3[2] = 2;
    let changed = transport_stream(0x0f, &changed_id3, ADTS);
    bytes.extend_from_slice(&changed[TS_PACKET..2 * TS_PACKET]);
    assert!(validate(bytes.into()).is_err());
}
