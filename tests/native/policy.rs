// Standalone parser tests. Input is an immutable view of an approved CPIO.
#[derive(Clone, Copy)]
struct Root<'a> {
    grants: Option<&'a [u8]>,
    listener: Option<&'a [u8]>,
}
impl<'a> Root<'a> {
    fn get(self, name: &[u8]) -> Result<&'a [u8], ()> {
        match name {
            b"etc/glenda/grants" => self.grants,
            b"etc/glenda/listeners" => self.listener,
            _ => None,
        }
        .ok_or(())
    }
}
#[path = "../../kernel/arch/src/user/application/policy.rs"]
mod policy;
use policy::Policy;
#[test]
fn listener_is_an_exact_endpoint() {
    let mut root = Root {
        grants: None,
        listener: None,
    };
    assert!(!Policy::load(root).unwrap().permits_listen());
    root.listener = Some(b"10.0.2.15:65000\n");
    let p = Policy::load(root).unwrap();
    assert!(p.permits_listen());
    assert!(p.permits_bind(0x0a00_020f_0000 | 65000));
    assert!(!p.permits_bind(65000));
    for bad in [
        b"0.0.0.0:65536\n".as_slice(),
        b"0.0.0.0:0\n",
        b"10.0.2.15:080\n",
        b"0.0.0.0:80",
        b"0.0.0.0:12\n0.0.0.0:13\n",
        b"10.0.2.16:80\n",
    ] {
        root.listener = Some(bad);
        assert!(Policy::load(root).is_err());
    }
}
#[test]
fn restricted_handles_include_aliases() {
    let mut root = Root {
        grants: Some(
            b"deny unix.files\ndeny eventfd\ndeny rt.ports\ndeny rt.threads\nclock-domain 1\n",
        ),
        listener: None,
    };
    let p = Policy::load(root).unwrap();
    for h in [2, 5, 12, 13, 14, 15, 0x10000, 0x1007f, 0x10080, 0x7fff_ffff] {
        assert!(!p.allows(h));
    }
    assert!(p.allows(4) && p.allows(8) && !p.eventfd);
    for bad in [
        b"deny rt.imagess\n".as_slice(),
        b"deny rt.images\ndeny rt.images\n",
        b"clock-domain 2\n",
    ] {
        root.grants = Some(bad);
        assert!(Policy::load(root).is_err());
    }
}
#[test]
fn thread_limit_is_a_single_positive_count() {
    let root = Root {
        grants: Some(b"thread-limit 2\n"),
        listener: None,
    };
    assert_eq!(Policy::load(root).unwrap().thread_limit, Some(2));
    for text in ["0", "65", "1\nthread-limit 1", "-1", "01", ""] {
        let input = format!("thread-limit {text}\n");
        let root = Root {
            grants: Some(input.as_bytes()),
            listener: None,
        };
        assert!(Policy::load(root).is_err());
    }
}
#[test]
fn wait_pipe_requires_port_wait_and_file_authority() {
    for grant in [
        b"deny unix.wait\n".as_slice(),
        b"deny unix.files\n",
        b"deny rt.ports\n",
    ] {
        let p = Policy::load(Root {
            grants: Some(grant),
            listener: None,
        })
        .unwrap();
        assert!(!p.allows(49));
        for h in [46, 47, 48] {
            assert_eq!(p.allows(h), grant == b"deny unix.files\n");
        }
    }
}

#[test]
fn identity_endpoint_is_an_explicit_restriction_of_process_authority() {
    let mut root = Root {
        grants: None,
        listener: None,
    };
    assert!(!Policy::load(root).unwrap().identity_endpoint);
    root.grants = Some(b"bind unix.process.identity\n");
    assert!(Policy::load(root).unwrap().identity_endpoint);
    for denied in [
        &b"deny unix.process\nbind unix.process.identity\n"[..],
        b"bind unix.process.identity\ndeny unix.process\n",
        b"bind unix.process.identity\nbind unix.process.identity\n",
        b"bind unix.process\n",
    ] {
        root.grants = Some(denied);
        assert!(Policy::load(root).is_err());
    }
}
