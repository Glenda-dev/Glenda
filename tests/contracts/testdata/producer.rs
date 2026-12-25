mod idl {
    include!("bindings.rs");
}

use idl::*;
use std::io::{self, Write};

fn main() {
    let request = GlendaStorageV1M2P0BlockReadRequest {
        arg_offset: 8192,
        arg_count: 4096,
    };
    let frame = request.encode().unwrap();
    assert_eq!((frame.op, frame.length), (2, 12));
    assert_eq!(
        GlendaStorageV1M2P0BlockReadRequest::decode(&frame),
        Some(request)
    );
    assert!(
        GlendaStorageV1M2P0BlockReadRequest::default()
            .encode()
            .is_none()
    );
    let open = GlendaFsV1M0P0FileSystemOpenRequest {
        arg_client_generation: 13,
        arg_operation_sequence: 29,
        arg_size: 8,
    }
    .encode()
    .unwrap();
    assert_eq!(open.length, 20);
    let mut out = io::stdout().lock();
    out.write_all(&frame.data[..12]).unwrap();
    out.write_all(&open.data[..20]).unwrap();
}
