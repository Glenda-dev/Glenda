//! Optional, in-tree command line in the last page of the loader's
//! read-only BootData allocation. This page is outside the GBI1 record.
//! The caller validates the region before passing a slice to this parser.
#![no_std]
pub mod hardware;

pub const PAGE: usize = 4096;
pub const MAX: usize = 1023;
pub const KEY: &str = "opt/glenda/cmdline";
const MAGIC: &[u8; 4] = b"GCL1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Quiet,
    Normal,
    Verbose,
    Audit,
}

#[derive(Debug, Clone, Copy)]
pub struct Options<'a> {
    pub text: &'a str,
    pub level: Level,
    pub init: Option<&'a str>,
    pub trace_syscalls: bool,
}

impl<'a> Options<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, &'static str> {
        if bytes.len() > MAX || bytes.iter().any(|b| !(0x20..=0x7e).contains(b)) {
            return Err("expected at most 1023 printable ASCII command line bytes");
        }
        let text = core::str::from_utf8(bytes).map_err(|_| "malformed kernel command line")?;
        let mut options = Self {
            text,
            level: Level::Normal,
            init: None,
            trace_syscalls: false,
        };
        for arg in text.split_ascii_whitespace() {
            match arg {
                "-v" | "verbose" | "loglevel=debug" => options.level = Level::Verbose,
                "quiet" | "loglevel=quiet" => options.level = Level::Quiet,
                "loglevel=info" => options.level = Level::Normal,
                "glenda.log=audit" => options.level = Level::Audit,
                "trace=syscalls" => options.trace_syscalls = true,
                _ if arg.starts_with("init=") => {
                    let path = &arg[5..];
                    if !path.starts_with('/')
                        || path.len() > 255
                        || path[1..].split('/').any(|s| matches!(s, "" | "." | ".."))
                    {
                        return Err("init requires an absolute executable path");
                    }
                    if options.init.replace(path).is_some() {
                        return Err("multiple init arguments");
                    }
                }
                _ if arg.starts_with("loglevel=") || arg.starts_with("glenda.log=") => {
                    return Err("unsupported kernel log level");
                }
                _ if arg.starts_with("root=") && arg != "root=/dev/vda" => {
                    return Err("only root=/dev/vda is supported");
                }
                _ if arg.starts_with("console=")
                    && !matches!(
                        arg,
                        "console=ttyS0" | "console=ttyS0,115200" | "console=ttyS0,115200n8"
                    ) =>
                {
                    return Err("only the ttyS0 console is supported");
                }
                _ => {} // Retain other user-space options verbatim in /proc/cmdline.
            }
        }
        Ok(options)
    }
}

pub fn encode(bytes: &[u8], page: &mut [u8]) -> Result<(), &'static str> {
    Options::parse(bytes)?;
    if page.len() != PAGE {
        return Err("wrong command line page size");
    }
    page.fill(0);
    if !bytes.is_empty() {
        page[..4].copy_from_slice(MAGIC);
        page[4..8].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
        page[8..8 + bytes.len()].copy_from_slice(bytes);
    }
    Ok(())
}

pub fn decode(page: &[u8]) -> Result<Options<'_>, &'static str> {
    if page.len() != PAGE {
        return Err("missing command line page");
    }
    if page.iter().all(|&b| b == 0) {
        return Options::parse(&[]);
    }
    let n = u32::from_le_bytes([page[4], page[5], page[6], page[7]]) as usize;
    if &page[..4] != MAGIC || !(1..=MAX).contains(&n) || page[8 + n..].iter().any(|&b| b != 0) {
        return Err("invalid command line page");
    }
    Options::parse(&page[8..8 + n])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserve_and_select() {
        let mut p = [0; PAGE];
        assert_eq!(decode(&p).unwrap().level, Level::Normal);
        let line = "quiet -v init=/bin/sh   trace=syscalls console=ttyS0,115200 user=42";
        encode(line.as_bytes(), &mut p).unwrap();
        let o = decode(&p).unwrap();
        assert_eq!(o.level, Level::Verbose);
        assert_eq!(o.init, Some("/bin/sh"));
        assert_eq!(o.text, line);
        assert!(o.trace_syscalls);
        encode(&[b'x'; MAX], &mut p).unwrap();
        assert_eq!(decode(&p).unwrap().text.len(), MAX);
        encode(&[], &mut p).unwrap();
        assert!(decode(&p).unwrap().text.is_empty());
    }

    #[test]
    fn reject_malformed_options() {
        for line in [
            "init=",
            "init=sh",
            "init=/../sh",
            "init=/bin//sh",
            "init=/bin/sh init=/sbin/init",
            "x\n",
            "x\0",
            "root=/dev/missing",
            "console=not-a-console",
            "loglevel=bad",
        ] {
            assert!(Options::parse(line.as_bytes()).is_err(), "{line:?}");
        }
        assert!(Options::parse(&[b'x'; MAX + 1]).is_err());
        let mut page = [0; PAGE];
        encode(b"-v", &mut page).unwrap();
        for i in [0, 4, 7, 9, PAGE - 1] {
            let mut broken = page;
            broken[i] = 0xff;
            assert!(decode(&broken).is_err());
        }
        assert!(decode(&page[1..]).is_err());
    }
}
