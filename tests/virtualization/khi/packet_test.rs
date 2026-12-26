//! Standalone host tests for the exact KHR1 bridge compiled into the guest.
use glenda_core::carrier::user_module::tool::Answer;
type Core<T> = Result<T, i64>;
mod channels {
    pub(super) const GENERATIONS: [u64; 3] = [101, 102, 103];
}
#[path = "../../../kernel/arch/src/startup/virtual_machine/manager/tool/exports/packet.rs"]
mod packet;
use packet::Expected;

#[test]
fn file_grant_only_accepts_this_live_exchange() {
    let mut heap = [0; 4096];
    heap[80..85].copy_from_slice(b"/motd");
    let mut body = [0; 36];
    body[0] = 81;
    body[8] = 17;
    body[16] = 5;
    body[20] = 1;
    body[28] = 80;
    let mut b = [0; 4224];
    let (e, n) = Expected::build(5, 1, 42, 5, 1, &body, &heap, &mut b).unwrap();
    assert_eq!(n, 89);
    assert_eq!(&b[84..89], b"/motd");
    assert_eq!(&b[64..84], &body[..20]);
    assert!(e.parse(5, 1, &b[..n]).is_err());
    b[6] = 2;
    b[40] = 16;
    b[44] = 0;
    b[56] = 103;
    let (a, token, _, _) = e.parse(5, 1, &b[..80]).unwrap();
    assert_eq!(token, 103);
    assert_eq!(a.len, 16);
    assert_eq!(&a.body[..16], &body[..16]);
    for i in (0..56).chain(64..80) {
        b[i] ^= 1;
        assert!(e.parse(5, 1, &b[..80]).is_err(), "field {i}");
        b[i] ^= 1;
    }
    for token in [0, 1] {
        b[56] = token;
        assert!(e.parse(5, 1, &b[..80]).is_err());
    }
    b[40] = 0;
    b[52] = 3;
    b[56] = 0;
    let (a, t, _, n) = e.parse(5, 1, &b[..64]).unwrap();
    assert_eq!((a.business, t, n), (3, 0, 0));
    b[52] = 4;
    assert!(e.parse(5, 1, &b[..64]).is_err());
    body[20] = 2;
    assert!(Expected::build(5, 1, 42, 5, 1, &body, &heap, &mut b).is_err());
    body[20] = 1;
    body[28..].fill(255);
    assert!(Expected::build(5, 1, 42, 5, 1, &body, &heap, &mut b).is_err());
}

#[test]
fn scalar_result_is_bounded_by_the_pinned_destination() {
    let mut b = [0; 4224];
    let mut body = [0; 28];
    body[8] = 2;
    body[12] = 1;
    body[20..].copy_from_slice(&4094u64.to_le_bytes());
    assert_eq!(packet::stream(&body[8..]), Ok((4094, 2)));
    let (e, n) = Expected::build(5, 1024, 14, 6, 1, &body, &[0; 4096], &mut b).unwrap();
    assert_eq!(n, 76);
    b[6] = 2;
    b[40] = 4;
    b[64] = 2;
    let (a, _, off, count) = e.parse(6, 1, &b[..70]).unwrap();
    assert_eq!((a.value, off, count), (2, 4094, 2));
    b[64] = 3;
    assert!(e.parse(6, 1, &b[..70]).is_err());
    b[48] = 3;
    assert!(e.parse(6, 1, &b[..71]).is_err());
    body[8] = 3;
    assert!(packet::stream(&body[8..]).is_err());
    body[8] = 0;
    assert!(packet::stream(&body[8..]).is_err());
}

#[test]
fn agent_exact_args_and_result_flags() {
    let mut b = [0; 4224];
    let mut heap = [0; 4096];
    heap[..15].copy_from_slice(b"\x01\0\0\0\x07\0\0\0version");
    let mut body = [0; 52];
    body[0] = 1;
    body[8] = 1;
    body[12] = 15;
    body[16] = 1;
    body[32] = 2;
    body[36] = 1;
    body[44] = 128;
    let (e, n) = Expected::build(6, 1, 9, 7, 1, &body, &heap, &mut b).unwrap();
    assert_eq!(n, 99);
    assert_eq!(&b[84..99], &heap[..15]);
    b[6] = 2;
    b[40] = 16;
    b[44] = 0;
    b[64..80].fill(0);
    b[72] = 2;
    b[76] = 1;
    let (a, t, off, out) = e.parse(7, 1, &b[..82]).unwrap();
    assert_eq!((a.len, t, off, out), (16, 0, 128, 2));
    b[76] = 2;
    assert!(e.parse(7, 1, &b[..82]).is_err());
    b[76] = 1;
    b[56] = 2;
    assert!(e.parse(7, 1, &b[..82]).is_err());
    heap[12] = 0;
    assert!(Expected::build(6, 1, 9, 7, 1, &body, &heap, &mut b).is_err());
}
