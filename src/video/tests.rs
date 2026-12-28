use super::*;
use base64::Engine;

// One 640x480 solid-red IDR and AVC configuration, encoded locally with
// Windows MediaComposition. No audio, sample timing or source media needed.
fn red() -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode("RkxWAQEAAAAJAAAAAAkAACoAAAAAAAAAFwAAAAABTUAe/+EAFmdNQB6VoCgPbARAAAD6AAA6mAPHCagBAARo7jyAAAAANQkAAHcAAAAAAAAAFwEAAAAAAAACCRAAAABoZbgECf/+vWfmWN0DdHeGn+emGG8JX/S6TCMUn3WTttVgAAADAAADAAADAw1YVffpiAAOJsAExCnugISI4ogtYsQzA/hlCFDpGUAAAAMAAAMAAAMAAAMAAAMAAAMAAAMAAAMAAAMAEvAAAACC").unwrap()
}
fn avc() -> Vec<u8> {
    flv(&mut red().as_slice()).unwrap()
}

#[test]
fn flv_configuration_and_declared_lengths() {
    let bytes = red();
    assert_eq!(avc().len(), 148);
    for n in 0..bytes.len() {
        assert!(flv(&mut &bytes[..n]).is_none());
    }
    let mut bad = bytes;
    bad[15..17].fill(0xff);
    assert!(flv(&mut bad.as_slice()).is_none());
}
#[test]
fn mxf_picture_skips_non_video_klvs_and_rejects_bad_ber() {
    let payload = avc();
    let mut key = vec![6, 14, 43, 52, 1, 2, 1, 1, 13, 1, 3, 1, 0x16, 1, 5, 0];
    let mut bytes = key.clone();
    bytes.extend([2, 0, 0]);
    key[12] = 0x15;
    bytes.extend(key);
    bytes.extend([0x83, 0, 0, payload.len() as u8]);
    bytes.extend(&payload);
    assert_eq!(picture(&mut bytes.as_slice()).unwrap(), payload);
    bytes[16] = 0x89;
    assert!(picture(&mut bytes.as_slice()).is_none());
}
#[test]
fn transport_stream_reassembles_across_adaptation_fields() {
    let payload = avc();
    for offset in [0, 4] {
        let mut bytes = vec![0; offset];
        bytes.extend([0x47, 0x41, 0, 0x30, 84]);
        bytes.extend([0; 84]);
        bytes.extend([0, 0, 1, 0xe0, 0, 0, 128, 0, 0]);
        bytes.extend(&payload[..90]);
        assert_eq!(bytes.len(), 188 + offset);
        bytes.extend(vec![0; offset]);
        bytes.extend([0x47, 1, 0, 0x31, 125]);
        bytes.extend([0; 125]);
        bytes.extend(&payload[90..]);
        assert_eq!(transport(&mut bytes.as_slice()).unwrap(), payload);
        bytes[188 + offset * 2 + 3] = 0x32;
        assert!(transport(&mut bytes.as_slice()).is_none());
    }
}

#[test]
fn transport_requires_parameter_sets_and_idr() {
    assert!(annex_b(b"\0\0\x01\x65").is_none());
    assert!(annex_b(b"\0\0\x01\x67\0\0\x01\x68").is_none());
    let mut input = avc();
    input.extend([0, 0, 1, 0x41, 0x80]);
    assert_eq!(annex_b(&input).unwrap(), avc());
}

#[test]
fn system_h264_decodes_red_keyframe() {
    let folder = std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .unwrap_or_default()
        .join("System32");
    if !folder.join("msmpeg2vdec.dll").is_file() || !folder.join("mfplat.dll").is_file() {
        return;
    }
    let image = decode(&avc(), 128).expect("Windows H.264 transform");
    assert_eq!(image.dimensions(), (128, 96));
    let p = image.get_pixel(64, 48);
    assert!(p[0] > 230 && p[1] < 20 && p[2] < 20 && p[3] == 255);
}
