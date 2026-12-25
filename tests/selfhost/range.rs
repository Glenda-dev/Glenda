// Compile against the packaged Alpine standard library, without replacing
// its copy implementation. Both arch and workload are checked at runtime.
use std::fs::{self, File};
use std::io::{self, Seek, Write};
use std::time::Instant;
fn main() -> io::Result<()> {
    let trace = std::env::args().nth(1).as_deref() == Some("trace");
    println!("RUST_RANGE_BEGIN {}", std::env::consts::ARCH);
    for (id, size, iterations) in [(0, 4096, 40), (1, 262144, 8)] {
        let bytes: Vec<_> = (0..size).map(|i| (i * 47 + i / 251) as u8).collect();
        fs::write("range.in", &bytes)?;
        let mut input = File::open("range.in")?;
        let mut output = File::create("range.out")?;
        for mode in 0..3 {
            let mut operation = || -> io::Result<()> {
                if mode == 0 {
                    assert_eq!(fs::copy("range.in", "range.path")?, size as u64);
                } else {
                    input.rewind()?;
                    output.rewind()?;
                    if mode == 1 {
                        assert_eq!(io::copy(&mut input, &mut output)?, size as u64);
                    } else {
                        output.write_all(&bytes)?;
                    }
                }
                Ok(())
            };
            operation()?;
            if !trace {
                for round in 0..5 {
                    let then = Instant::now();
                    for _ in 0..iterations {
                        operation()?;
                    }
                    let ns = then.elapsed().as_nanos();
                    println!(
                        "RUST_RANGE {} {} {} {}",
                        id * 3 + mode,
                        round,
                        iterations,
                        ns
                    );
                }
            }
            let path = if mode == 0 { "range.path" } else { "range.out" };
            assert_eq!(fs::read(path)?, bytes);
        }
        output.sync_all()?;
        drop(output);
        drop(input);
        for path in ["range.in", "range.out", "range.path"] {
            fs::remove_file(path)?;
        }
    }
    println!("RUST_RANGE_PASS");
    Ok(())
}
