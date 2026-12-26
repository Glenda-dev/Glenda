use crate::{Boot, Error};
fn header() -> [u8; 128] {
    let mut b = [0; 128];
    b[..4].copy_from_slice(b"GNA1");
    b[8] = 1;
    b[24] = 7;
    b[41] = 16;
    b
}
#[test]
fn exact_block_and_raw_argument() {
    let mut b = header();
    let empty = Boot::parse(&b[..64]).unwrap();
    assert_eq!(
        empty.handle(b"input", b"glenda.fs.File@1.0.0"),
        Err(Error::Missing)
    );
    b[48] = 1;
    b[64] = 72;
    b[68] = 1;
    b[72] = 255;
    assert!(Boot::parse(&b[..73]).is_err());
    assert_eq!(Boot::parse(&b[..74]).unwrap().argument(0), Some(&[255][..]));
    b[64] = 71;
    assert!(Boot::parse(&b).is_err());
    b[48..52].fill(255);
    assert!(Boot::parse(&b).is_err());
}
#[test]
fn duplicate_environment_is_rejected() {
    let mut b = header();
    b[52] = 2;
    b[96] = b'A';
    for base in [64, 80] {
        b[base] = 96;
        b[base + 4] = 1;
        b[base + 8] = 97;
    }
    assert!(Boot::parse(&b).is_err());
    b[52] = 1;
    assert_eq!(Boot::parse(&b).unwrap().environment(b"A"), Some(&[][..]));
    b[96] = b'=';
    assert!(Boot::parse(&b).is_err());
}
#[test]
fn exact_protocol_and_handle() {
    let mut b = header();
    b[56] = 1;
    b[64] = 88;
    b[68] = 5;
    b[72] = 94;
    b[76] = 20;
    b[80] = 42;
    b[88..115].copy_from_slice(b"input\0glenda.fs.File@1.0.0\0");
    let view = Boot::parse(&b[..115]).unwrap();
    assert_eq!(view.handle(b"input", b"glenda.fs.File@1.0.0"), Ok(42));
    assert_eq!(
        view.handle(b"input", b"glenda.fs.File@1.0.1"),
        Err(Error::Missing)
    );
    b[80] = 0;
    assert!(Boot::parse(&b).is_err());
    b[80] = 42;
    b[94] = b'G';
    assert!(Boot::parse(&b).is_err());
}
