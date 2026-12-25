use anyhow::Result;
use clap::{Parser, Subcommand};
use glenda_idl::Catalog;
use std::path::PathBuf;

#[derive(Parser)]
#[command(version, about = "Compile and verify Glenda IDL contracts")]
struct Args {
    #[arg(long, default_value = "interfaces", global = true)]
    interfaces: PathBuf,
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Check all declarations and compare against reviewed digests.
    Check,
    /// Compile a complete catalog and generate language bindings.
    Generate {
        #[arg(long)]
        out: PathBuf,
    },
    /// Write candidate snapshots in a separate directory for review.
    Snapshot {
        #[arg(long)]
        out: PathBuf,
    },
}

fn main() -> Result<()> {
    let args = Args::parse();
    let catalog = Catalog::load(&args.interfaces)?;
    match args.command {
        Action::Check => catalog.verify_snapshots(&args.interfaces)?,
        Action::Generate { out } => catalog.generate(out)?,
        Action::Snapshot { out } => {
            std::fs::create_dir_all(&out)?;
            anyhow::ensure!(
                !out.canonicalize()?
                    .starts_with(args.interfaces.canonicalize()?),
                "candidate snapshots must be outside the source directory"
            );
            catalog.write_snapshots(out)?;
        }
    }
    let protocols = catalog
        .libraries
        .values()
        .flat_map(|lib| lib.protocols.values());
    println!(
        "{} libraries, {} protocols, {} methods",
        catalog.libraries.len(),
        protocols.clone().count(),
        protocols.map(|p| p.methods.len()).sum::<usize>()
    );
    Ok(())
}
