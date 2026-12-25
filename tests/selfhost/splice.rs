use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::os::unix::io::{AsRawFd, FromRawFd};
use std::time::Instant;

extern "C" {
    fn dup2(old: i32, new: i32) -> i32;
}

fn main() -> io::Result<()> {
    let trace = std::env::args().nth(1).as_deref() == Some("trace");
    println!("RUST_SPLICE_BEGIN {}", std::env::consts::ARCH);
    for (id, size) in [(0, 512), (1, 8192)] {
        let data: Vec<_> = (0..size).map(|i| (i * 47 + i / 251) as u8).collect();
        fs::write("splice.in", &data)?;
        let mut input = File::open("splice.in")?;
        let mut output = File::create("splice.out")?;
        let (read, write) = io::pipe()?;
        // Use descriptor 0 just like a command with piped stdin.
        assert_eq!(unsafe { dup2(read.as_raw_fd(), 0) }, 0);
        let mut pipe = unsafe { File::from_raw_fd(0) };
        let mut write = File::from(std::os::fd::OwnedFd::from(write));
        let mut buf = vec![0; size];
        for mode in 0..4 {
            let mut step = || -> io::Result<()> {
                if mode < 2 {
                    write.write_all(&data)?;
                    output.rewind()?;
                    if mode == 0 {
                        assert_eq!(
                            io::copy(&mut (&mut pipe).take(size as u64), &mut output)?,
                            size as u64
                        );
                    } else {
                        pipe.read_exact(&mut buf)?;
                        output.write_all(&buf)?;
                    }
                } else {
                    input.rewind()?;
                    if mode == 2 {
                        assert_eq!(
                            io::copy(&mut (&mut input).take(size as u64), &mut write)?,
                            size as u64
                        );
                    } else {
                        input.read_exact(&mut buf)?;
                        write.write_all(&buf)?;
                    }
                    pipe.read_exact(&mut buf)?;
                    assert_eq!(buf, data);
                }
                Ok(())
            };
            step()?;
            if !trace {
                for round in 0..5 {
                    let start = Instant::now();
                    for _ in 0..32 {
                        step()?;
                    }
                    println!(
                        "RUST_SPLICE {} {} 32 {}",
                        id * 4 + mode,
                        round,
                        start.elapsed().as_nanos()
                    );
                }
            }
            assert_eq!(fs::read("splice.out")?, data);
        }
        output.sync_all()?;
        fs::remove_file("splice.in")?;
        fs::remove_file("splice.out")?;
        // fd 0 stays occupied until the next dup2.
        std::mem::forget(pipe);
    }
    println!("RUST_SPLICE_PASS");
    Ok(())
}
