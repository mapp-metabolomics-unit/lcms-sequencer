use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::Deserialize;
use std::path::{Path, PathBuf};

use lcms_sequencer::{
    GenerateConfig, Polarity, Position, Rack, default_date_string, generate_sequence, validate_date,
};

// ---------------------------------------------------------------------------
// TOML profile
// ---------------------------------------------------------------------------

/// All fields are optional — only the ones set in the file override CLI defaults.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    initials: Option<String>,
    methods_file: Option<String>,
    method_pos: Option<String>,
    method_neg: Option<String>,
    polarity: Option<CliPolarity>,
    start_rack: Option<String>,
    qc_position: Option<String>,
    blank_position: Option<String>,
    qc_id: Option<String>,
    ext_qc_id: Option<String>,
    blank_id: Option<String>,
    qc_count: Option<usize>,
    qc_interval: Option<usize>,
    randomize: Option<bool>,
    seed: Option<ProfileSeed>,
    pre_blanks: Option<usize>,
    ext_qc_file: Option<String>,
    opening_blanks: Option<usize>,
    opening_qc: Option<usize>,
    post_blanks: Option<usize>,
    standby_method: Option<String>,
    standby_count: Option<usize>,
    output: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum ProfileSeed {
    Integer(u64),
    Decimal(String),
}

impl Profile {
    fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read config '{}'", path.display()))?;
        toml::from_str(&text)
            .with_context(|| format!("failed to parse config '{}'", path.display()))
    }

    fn load_auto(explicit: Option<&Path>) -> Result<Self> {
        match explicit {
            Some(p) => Self::load(p),
            None => {
                let default = Path::new("lcms-sequencer.toml");
                if default.exists() {
                    Self::load(default)
                } else {
                    Ok(Self::default())
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

#[derive(Parser)]
#[command(name = "lcms-sequencer")]
#[command(about = "Generate Xcalibur LCMS sequence CSV files")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    Generate(GenerateArgs),
}

#[derive(Args)]
struct GenerateArgs {
    // --- run-specific (no config equivalent) ---
    #[arg(
        long,
        value_name = "FILE",
        help = "Plain text file: one sample ID per line"
    )]
    samples: PathBuf,
    #[arg(long, value_name = "STR", help = "Batch/study name used in filenames")]
    batch: Option<String>,
    #[arg(long, value_name = "YYYYMMDD", help = "Override date (default: today)")]
    date: Option<String>,
    #[arg(
        long,
        value_name = "FILE",
        help = "TOML profile (default: lcms-sequencer.toml if present)"
    )]
    config: Option<PathBuf>,

    // --- overridable (all take priority over profile) ---
    #[arg(long, value_name = "STR", help = "User initials")]
    initials: Option<String>,
    #[arg(long, value_name = "FILE", help = "Methods CSV [default: methods.csv]")]
    methods_file: Option<PathBuf>,
    #[arg(long, value_name = "NAME", help = "Positive-mode method name")]
    method_pos: Option<String>,
    #[arg(long, value_name = "NAME", help = "Negative-mode method name")]
    method_neg: Option<String>,
    #[arg(long, value_enum, help = "Ionization mode [default: pos]")]
    polarity: Option<CliPolarity>,
    #[arg(long, value_name = "G|R|Y|B", help = "Starting rack [default: R]")]
    start_rack: Option<String>,
    #[arg(long, value_name = "RACK:WELL", help = "Fixed QC well [default: G:B1]")]
    qc_position: Option<String>,
    #[arg(
        long,
        value_name = "RACK:WELL",
        help = "Fixed blank well [default: G:F1]"
    )]
    blank_position: Option<String>,
    #[arg(long, value_name = "STR", help = "QC filename prefix [default: QC]")]
    qc_id: Option<String>,
    #[arg(
        long,
        value_name = "STR",
        help = "External QC filename prefix [default: MAPP_QC]"
    )]
    ext_qc_id: Option<String>,
    #[arg(
        long,
        value_name = "STR",
        help = "Blank label in rack sheet [default: MAPP_Blank]"
    )]
    blank_id: Option<String>,
    #[arg(
        long,
        value_name = "N",
        help = "QC injections per interval [default: 1]"
    )]
    qc_count: Option<usize>,
    #[arg(
        long,
        value_name = "N",
        help = "Insert QC every N samples; 0 = off [default: 0]"
    )]
    qc_interval: Option<usize>,
    #[arg(long, help = "Randomize sample order")]
    randomize: bool,
    #[arg(long, value_name = "u64", help = "Seed for randomized sample order")]
    seed: Option<u64>,
    #[arg(long, value_name = "N", help = "Pre-batch blanks [default: 0]")]
    pre_blanks: Option<usize>,
    #[arg(long, value_name = "FILE", help = "External QC CSV (id,position)")]
    ext_qc_file: Option<PathBuf>,
    #[arg(
        long,
        value_name = "N",
        help = "Opening blanks after ext QC [default: 0]"
    )]
    opening_blanks: Option<usize>,
    #[arg(
        long,
        value_name = "N",
        help = "Internal QC injections at batch open [default: 0]"
    )]
    opening_qc: Option<usize>,
    #[arg(long, value_name = "N", help = "Post-batch blanks [default: 0]")]
    post_blanks: Option<usize>,
    #[arg(
        long,
        value_name = "NAME",
        help = "Standby method name (polarity-agnostic)"
    )]
    standby_method: Option<String>,
    #[arg(long, value_name = "N", help = "Standby injections [default: 1]")]
    standby_count: Option<usize>,
    #[arg(long, value_name = "FILE", help = "Output CSV [default: sequence.csv]")]
    output: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, ValueEnum, Deserialize)]
#[serde(rename_all = "lowercase")]
enum CliPolarity {
    Pos,
    Neg,
    Both,
}

impl From<CliPolarity> for Polarity {
    fn from(v: CliPolarity) -> Self {
        match v {
            CliPolarity::Pos => Self::Pos,
            CliPolarity::Neg => Self::Neg,
            CliPolarity::Both => Self::Both,
        }
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Commands::Generate(args) => generate_sequence(args.into_config()?)?,
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Config resolution: CLI > profile > hardcoded default
// ---------------------------------------------------------------------------

impl GenerateArgs {
    fn into_config(self) -> Result<GenerateConfig> {
        let profile = Profile::load_auto(self.config.as_deref())?;

        // Macro: CLI flag takes priority, then profile, then literal default
        macro_rules! resolve {
            ($cli:expr, $prof:expr, $default:expr) => {
                $cli.or($prof).unwrap_or($default)
            };
        }
        macro_rules! resolve_opt {
            ($cli:expr, $prof:expr) => {
                $cli.or($prof)
            };
        }

        let initials = self
            .initials
            .or(profile.initials)
            .with_context(|| "--initials is required (or set 'initials' in profile)")?;

        let polarity: Polarity = resolve!(self.polarity, profile.polarity, CliPolarity::Pos).into();

        let method_pos = resolve_opt!(self.method_pos, profile.method_pos);
        let method_neg = resolve_opt!(self.method_neg, profile.method_neg);

        match polarity {
            Polarity::Pos if method_pos.is_none() => {
                bail!("--method-pos required (or set in profile) when --polarity is pos")
            }
            Polarity::Neg if method_neg.is_none() => {
                bail!("--method-neg required (or set in profile) when --polarity is neg")
            }
            Polarity::Both if method_pos.is_none() || method_neg.is_none() => {
                bail!(
                    "--method-pos and --method-neg required (or set in profile) when --polarity is both"
                )
            }
            _ => {}
        }

        let date = self.date.unwrap_or_else(default_date_string);
        validate_date(&date)?;

        let methods_file: PathBuf = self
            .methods_file
            .or(profile.methods_file.map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("methods.csv"));

        let qc_position = Position::parse(&resolve!(
            self.qc_position,
            profile.qc_position,
            "G:B1".to_string()
        ))?;
        let blank_position = Position::parse(&resolve!(
            self.blank_position,
            profile.blank_position,
            "G:F1".to_string()
        ))?;

        // --randomize is a boolean flag: CLI true wins; otherwise fall back to profile
        let randomize = if self.randomize {
            true
        } else {
            profile.randomize.unwrap_or(false)
        };
        let seed = match (self.seed, profile.seed) {
            (Some(seed), _) | (None, Some(ProfileSeed::Integer(seed))) => Some(seed),
            (None, Some(ProfileSeed::Decimal(decimal))) => Some(
                decimal
                    .parse()
                    .context("profile seed must be a decimal u64")?,
            ),
            (None, None) => None,
        };

        let ext_qc_file: Option<PathBuf> =
            self.ext_qc_file.or(profile.ext_qc_file.map(PathBuf::from));

        Ok(GenerateConfig {
            samples_file: self.samples,
            batch: self.batch.unwrap_or_default(),
            initials,
            date,
            methods_file,
            method_pos,
            method_neg,
            polarity,
            start_rack: Rack::parse(&resolve!(
                self.start_rack,
                profile.start_rack,
                "R".to_string()
            ))?,
            qc_position,
            blank_position,
            qc_id: resolve!(self.qc_id, profile.qc_id, "QC".to_string()),
            ext_qc_id: resolve!(self.ext_qc_id, profile.ext_qc_id, "MAPP_QC".to_string()),
            blank_id: resolve!(self.blank_id, profile.blank_id, "MAPP_Blank".to_string()),
            qc_count: resolve!(self.qc_count, profile.qc_count, 1),
            qc_interval: resolve!(self.qc_interval, profile.qc_interval, 0),
            randomize,
            seed,
            output: self
                .output
                .or(profile.output.map(PathBuf::from))
                .unwrap_or_else(|| PathBuf::from("sequence.csv")),
            pre_blanks: resolve!(self.pre_blanks, profile.pre_blanks, 0),
            post_blanks: resolve!(self.post_blanks, profile.post_blanks, 0),
            ext_qc_file,
            opening_blanks: resolve!(self.opening_blanks, profile.opening_blanks, 0),
            opening_qc: resolve!(self.opening_qc, profile.opening_qc, 0),
            standby_method: resolve_opt!(self.standby_method, profile.standby_method),
            standby_count: resolve!(self.standby_count, profile.standby_count, 1),
        })
    }
}
