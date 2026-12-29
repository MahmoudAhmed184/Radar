use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use radar_release_tool::{
    DeltaKind, DeltaRequest, build_verified_delta, pack_tar_zst, seed_smoke_database,
};

#[derive(Parser)]
#[command(
    name = "radar-release-tool",
    about = "Deterministic .tar.zst packer, fast-diff rnpatch-v1 delta generator, and smoke DB seeder for Radar releases"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Pack a directory into a deterministic rune-update .tar.zst payload.
    PackZst {
        /// Source directory to archive.
        #[arg(long)]
        src: PathBuf,
        /// Destination .tar.zst archive path.
        #[arg(long)]
        out: PathBuf,
        /// Optional top-level directory prefix inside the archive (e.g. "Radar.app").
        #[arg(long)]
        root_prefix: Option<String>,
        /// Zstandard compression level (1..=22).
        #[arg(long, default_value_t = 19)]
        level: i32,
        /// Round-trip unpack the generated archive into a temporary directory to verify integrity.
        #[arg(long)]
        verify: bool,
    },

    /// Generate and verify an rnpatch-v1 binary delta patch using rune-update fast-diff.
    Delta {
        /// Target archive layout kind.
        #[arg(long, value_enum)]
        kind: DeltaKind,
        /// Prior release archive or AppImage.
        #[arg(long)]
        old: PathBuf,
        /// Signed target release archive or AppImage.
        #[arg(long)]
        new: PathBuf,
        /// Output .rnpatch file path (deleted if discarded by size ratio gate).
        #[arg(long)]
        out: PathBuf,
        /// Expected SHA-256 hex digest of the signed target archive (--new).
        #[arg(long)]
        target_sha256: String,
        /// Discard patches whose size is at or above this percentage of the full target archive.
        #[arg(long, default_value_t = 75)]
        max_ratio_percent: u64,
        /// Zstandard compression level (1..=22).
        #[arg(long, default_value_t = 19)]
        level: i32,
        /// Skip round-trip apply_patch verification (not recommended in release CI).
        #[arg(long)]
        no_verify_apply: bool,
    },

    /// Create a migrated, seeded temporary SQLite database for packaged headless smoke launches.
    SeedSmokeDb {
        /// Destination SQLite database file path.
        #[arg(long)]
        out: PathBuf,
    },
}

fn run(cli: Cli) -> Result<String, String> {
    match cli.command {
        Commands::PackZst {
            src,
            out,
            root_prefix,
            level,
            verify,
        } => {
            let summary = pack_tar_zst(&src, &out, root_prefix.as_deref(), level, verify)?;
            serde_json::to_string_pretty(&summary).map_err(|e| e.to_string())
        }
        Commands::Delta {
            kind,
            old,
            new,
            out,
            target_sha256,
            max_ratio_percent,
            level,
            no_verify_apply,
        } => {
            let summary = build_verified_delta(&DeltaRequest {
                kind,
                old_path: &old,
                new_path: &new,
                out_path: &out,
                expected_to_sha256: &target_sha256,
                max_ratio_percent,
                zstd_level: level,
                verify_apply: !no_verify_apply,
            })?;
            serde_json::to_string_pretty(&summary).map_err(|e| e.to_string())
        }
        Commands::SeedSmokeDb { out } => {
            let summary = seed_smoke_database(&out)?;
            serde_json::to_string_pretty(&summary).map_err(|e| e.to_string())
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(json) => {
            println!("{json}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
