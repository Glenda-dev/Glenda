#[path = "../src/log_buffer.rs"]
mod log_buffer;

use core::fmt::Write;
use log_buffer::LogBuffer;

#[test]
fn partial_queries_wrap_and_clear() {
    let mut buf = LogBuffer::<7>::new();
    let mut expected = Vec::new();
    for i in 0..100 {
        let text = "abcdefghijklmn";
        let fragment = &text[..i % (text.len() + 1)];
        buf.write_str(fragment).unwrap();
        expected.extend_from_slice(fragment.as_bytes());
        for k in 0..=9 {
            let mut out = [0xff; 9];
            let n = buf.last(&mut out[..k], false);
            assert_eq!(n, k.min(7).min(expected.len()));
            assert_eq!(out[..n], expected[expected.len() - n..]);
            assert!(out[n..].iter().all(|b| *b == 0xff));
        }
        if i % 13 == 0 {
            let mut out = [0; 2];
            let n = buf.last(&mut out, true);
            assert_eq!(out[..n], expected[expected.len() - n..]);
            assert_eq!(buf.last(&mut out, false), 0);
            expected.clear();
        }
    }
}
