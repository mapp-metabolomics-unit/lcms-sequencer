use anyhow::{Context, Result, bail};
use chrono::{Local, NaiveDate};
use rand::SeedableRng;
use rand::seq::SliceRandom;
use rand_chacha::ChaCha8Rng;
use serde::Deserialize;
use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

const XCALIBUR_DATA_PATH: &str = r"C:\Xcalibur\data";
const HEADER_ROW: &str = "Sample Type,File Name,Sample ID,Path,Instrument Method,Process Method,Calibration File,Position,Inj Vol,Level,Sample Wt,Sample Vol,ISTD Amt,Dil Factor,L1 Study,L2 Client,L3 Laboratory,L4 Company,L5 Phone,Comment,Sample Name";

// ---------------------------------------------------------------------------
// Polarity / Mode
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Polarity {
    Pos,
    Neg,
    Both,
}

impl Polarity {
    fn modes(self) -> &'static [Mode] {
        match self {
            Self::Pos => &[Mode::Pos],
            Self::Neg => &[Mode::Neg],
            Self::Both => &[Mode::Pos, Mode::Neg],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Pos,
    Neg,
}

impl Mode {
    fn suffix(self) -> &'static str {
        match self {
            Self::Pos => "",
            Self::Neg => "_neg",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Pos => "pos",
            Self::Neg => "neg",
        }
    }
}

// ---------------------------------------------------------------------------
// Rack / Position
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Rack {
    G,
    R,
    Y,
    B,
}

impl Rack {
    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_uppercase().as_str() {
            "G" => Ok(Self::G),
            "R" => Ok(Self::R),
            "Y" => Ok(Self::Y),
            "B" => Ok(Self::B),
            _ => bail!("invalid rack '{value}'; expected one of G, R, Y, B"),
        }
    }

    fn ordered_from(start: Self) -> [Self; 4] {
        let base = [Self::G, Self::R, Self::Y, Self::B];
        let idx = base
            .iter()
            .position(|r| *r == start)
            .expect("start rack must exist");
        [
            base[idx],
            base[(idx + 1) % 4],
            base[(idx + 2) % 4],
            base[(idx + 3) % 4],
        ]
    }
}

impl fmt::Display for Rack {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::G => "G",
            Self::R => "R",
            Self::Y => "Y",
            Self::B => "B",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Position {
    rack: Rack,
    row: char,
    column: u8,
}

impl Position {
    pub fn parse(value: &str) -> Result<Self> {
        let (rack_text, well_text) = value
            .trim()
            .split_once(':')
            .with_context(|| format!("invalid position '{value}'; expected RACK:WELL e.g. R:A1"))?;

        let rack = Rack::parse(rack_text)?;
        let mut chars = well_text.chars();
        let row = chars
            .next()
            .with_context(|| format!("missing row in well '{well_text}'"))?
            .to_ascii_uppercase();
        let column_text: String = chars.collect();

        if !matches!(row, 'A'..='F') {
            bail!("invalid row '{row}' in '{value}'; expected A-F");
        }
        let column: u8 = column_text
            .parse()
            .with_context(|| format!("invalid column '{column_text}' in '{value}'"))?;
        if !(1..=9).contains(&column) {
            bail!("invalid column {column} in '{value}'; expected 1-9");
        }

        Ok(Self { rack, row, column })
    }

    fn rack_order(rack: Rack) -> u8 {
        match rack {
            Rack::G => 0,
            Rack::R => 1,
            Rack::Y => 2,
            Rack::B => 3,
        }
    }

    fn sort_key(self) -> (u8, u8, u8) {
        (
            Self::rack_order(self.rack),
            self.row as u8 - b'A',
            self.column - 1,
        )
    }

    fn from_slot(rack: Rack, slot: usize) -> Self {
        Self {
            rack,
            row: char::from(b'A' + (slot / 9) as u8),
            column: (slot % 9 + 1) as u8,
        }
    }
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}{}", self.rack, self.row, self.column)
    }
}

// ---------------------------------------------------------------------------
// Config
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct GenerateConfig {
    pub samples_file: PathBuf,
    pub batch: String,
    pub initials: String,
    pub date: String,
    pub methods_file: PathBuf,
    pub method_pos: Option<String>,
    pub method_neg: Option<String>,
    pub polarity: Polarity,
    pub start_rack: Rack,
    pub qc_position: Position,
    pub blank_position: Position,
    pub qc_id: String,
    pub ext_qc_id: String,
    pub blank_id: String,
    pub qc_count: usize,
    pub qc_interval: usize,
    pub randomize: bool,
    pub seed: Option<u64>,
    pub output: PathBuf,
    // --- sequence framing ---
    pub pre_blanks: usize,
    pub post_blanks: usize,
    pub ext_qc_file: Option<PathBuf>,
    pub opening_blanks: usize,
    pub opening_qc: usize,
    pub standby_method: Option<String>,
    pub standby_count: usize,
}

// ---------------------------------------------------------------------------
// Methods catalog
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct MethodCsvRow {
    name: String,
    path: String,
    polarity: String,
}

#[derive(Debug, Clone)]
struct MethodDefinition {
    name: String,
    path: String,
    /// None means polarity-agnostic (e.g. standby/wash methods)
    polarity: Option<Mode>,
}

#[derive(Debug)]
struct MethodCatalog {
    methods: Vec<MethodDefinition>,
}

impl MethodCatalog {
    fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            bail!(
                "methods file '{}' not found. Create a CSV with headers name,path,polarity",
                path.display()
            );
        }

        let mut reader = csv::Reader::from_path(path)
            .with_context(|| format!("failed to open methods file '{}'", path.display()))?;
        let mut methods = Vec::new();

        for row in reader.deserialize::<MethodCsvRow>() {
            let row = row.with_context(|| format!("bad row in '{}'", path.display()))?;
            let polarity = match row.polarity.trim().to_ascii_lowercase().as_str() {
                "pos" => Some(Mode::Pos),
                "neg" => Some(Mode::Neg),
                "any" | "standby" | "" => None,
                other => bail!(
                    "invalid polarity '{other}' in '{}'; expected pos, neg, or any",
                    path.display()
                ),
            };
            methods.push(MethodDefinition {
                name: row.name.trim().to_string(),
                path: row.path.trim().to_string(),
                polarity,
            });
        }

        if methods.is_empty() {
            bail!("methods file '{}' is empty", path.display());
        }

        Ok(Self { methods })
    }

    /// Look up by name + polarity (pos/neg methods).
    fn resolve(&self, requested: Option<&str>, mode: Mode, path: &Path) -> Result<&str> {
        let name = requested.with_context(|| match mode {
            Mode::Pos => "--method-pos required when --polarity is pos or both",
            Mode::Neg => "--method-neg required when --polarity is neg or both",
        })?;

        self.methods
            .iter()
            .find(|m| m.name == name && m.polarity == Some(mode))
            .map(|m| m.path.as_str())
            .with_context(|| {
                let avail = self.list_by_mode(Some(mode));
                format!(
                    "method '{name}' ({}) not found in '{}'. Available: {avail}",
                    mode.label(),
                    path.display()
                )
            })
    }

    /// Look up by name only — for standby/wash methods where polarity doesn't matter.
    fn resolve_any(&self, name: &str, path: &Path) -> Result<&str> {
        self.methods
            .iter()
            .find(|m| m.name == name)
            .map(|m| m.path.as_str())
            .with_context(|| {
                let avail = self.list_by_mode(None);
                format!(
                    "standby method '{name}' not found in '{}'. Available any-polarity methods: {avail}",
                    path.display()
                )
            })
    }

    fn list_by_mode(&self, mode: Option<Mode>) -> String {
        let mut names: Vec<_> = self
            .methods
            .iter()
            .filter(|m| mode.is_none() || m.polarity == mode || m.polarity.is_none())
            .map(|m| m.name.clone())
            .collect();
        names.sort();
        if names.is_empty() {
            "none".into()
        } else {
            names.join(", ")
        }
    }
}

// ---------------------------------------------------------------------------
// External QC samples
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct ExtQcCsvRow {
    id: String,
    position: String,
}

#[derive(Debug, Clone)]
struct ExtQcSample {
    id: String,
    position: Position,
}

fn load_ext_qc_samples(path: Option<&Path>) -> Result<Vec<ExtQcSample>> {
    let path = match path {
        Some(p) => p,
        None => return Ok(Vec::new()),
    };

    if !path.exists() {
        bail!("ext-qc file '{}' not found", path.display());
    }

    let mut reader = csv::Reader::from_path(path)
        .with_context(|| format!("failed to open ext-qc file '{}'", path.display()))?;
    let mut samples = Vec::new();

    for row in reader.deserialize::<ExtQcCsvRow>() {
        let row = row.with_context(|| format!("bad row in '{}'", path.display()))?;
        samples.push(ExtQcSample {
            id: row.id.trim().to_string(),
            position: Position::parse(row.position.trim())?,
        });
    }

    Ok(samples)
}

// ---------------------------------------------------------------------------
// Sequence entry types (main samples only)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SampleRole {
    Regular,
    Qc,
    Blank,
}

#[derive(Debug, Clone)]
enum SequenceEntry {
    Sample {
        sample_id: String,
        position: Position,
    },
    InsertedQc {
        position: Position,
    },
}

// ---------------------------------------------------------------------------
// Position allocator
// ---------------------------------------------------------------------------

struct PositionAllocator {
    rack_order: [Rack; 4],
    rack_index: usize,
    slot_index: usize,
    reserved: HashSet<Position>,
}

impl PositionAllocator {
    fn new(start_rack: Rack, reserved: HashSet<Position>) -> Self {
        Self {
            rack_order: Rack::ordered_from(start_rack),
            rack_index: 0,
            slot_index: 0,
            reserved,
        }
    }

    fn next(&mut self) -> Position {
        loop {
            let rack = self.rack_order[self.rack_index];
            let candidate = Position::from_slot(rack, self.slot_index);
            self.slot_index += 1;
            if self.slot_index == 54 {
                self.slot_index = 0;
                self.rack_index = (self.rack_index + 1) % self.rack_order.len();
            }
            if !self.reserved.contains(&candidate) {
                return candidate;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Fully-resolved output row
// ---------------------------------------------------------------------------

struct OutputRow {
    filename: String,
    position: Position,
    instrument_method: String,
}

// ---------------------------------------------------------------------------
// Public helpers
// ---------------------------------------------------------------------------

pub fn default_date_string() -> String {
    Local::now().format("%Y%m%d").to_string()
}

pub fn validate_date(date: &str) -> Result<()> {
    NaiveDate::parse_from_str(date, "%Y%m%d")
        .with_context(|| format!("invalid date '{date}'; expected YYYYMMDD"))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

pub fn generate_sequence(config: GenerateConfig) -> Result<()> {
    if !config.randomize && config.seed.is_some() {
        bail!(
            "--seed requires randomization. Use --randomize or set randomize = true in the profile"
        );
    }

    validate_date(&config.date)?;

    let samples = load_samples(&config.samples_file)?;
    let ext_qcs = load_ext_qc_samples(config.ext_qc_file.as_deref())?;
    let methods = MethodCatalog::load(&config.methods_file)?;

    // Resolve method paths upfront
    let pos_path = match config.polarity {
        Polarity::Pos | Polarity::Both => Some(
            methods
                .resolve(
                    config.method_pos.as_deref(),
                    Mode::Pos,
                    &config.methods_file,
                )?
                .to_owned(),
        ),
        Polarity::Neg => None,
    };
    let neg_path = match config.polarity {
        Polarity::Neg | Polarity::Both => Some(
            methods
                .resolve(
                    config.method_neg.as_deref(),
                    Mode::Neg,
                    &config.methods_file,
                )?
                .to_owned(),
        ),
        Polarity::Pos => None,
    };
    let standby_path = config
        .standby_method
        .as_deref()
        .map(|name| {
            methods
                .resolve_any(name, &config.methods_file)
                .map(ToOwned::to_owned)
        })
        .transpose()?;

    // Build main sample entries; qc_base is the ID used for auto-inserted QCs
    let seed = config
        .randomize
        .then(|| config.seed.unwrap_or_else(rand::random));
    let (main_entries, qc_base) = build_main_entries(&samples, &config, seed);

    // Assemble all rows section by section.
    // Pattern: for every logical injection, emit one row per active mode immediately
    // (modes as inner loop). This interleaves pos/neg for polarity=both everywhere.
    // Standby is the sole exception: always exactly once, no polarity suffix.
    let mut rows: Vec<OutputRow> = Vec::new();

    let modes = config.polarity.modes();

    // Helper closure: method path for a given mode
    let method_for = |mode: Mode| -> Result<&str> {
        method_path_for_mode(mode, pos_path.as_deref(), neg_path.as_deref())
    };

    // --- PRE ---
    for n in 1..=config.pre_blanks {
        for &mode in modes {
            rows.push(OutputRow {
                filename: blank_filename(&config, "pre", n, mode.suffix()),
                position: config.blank_position,
                instrument_method: method_for(mode)?.to_owned(),
            });
        }
    }
    for qc in &ext_qcs {
        for &mode in modes {
            rows.push(OutputRow {
                filename: ext_qc_filename(&config, &qc.id, mode.suffix()),
                position: qc.position,
                instrument_method: method_for(mode)?.to_owned(),
            });
        }
    }

    // --- OPENING ---
    for n in 1..=config.opening_blanks {
        for &mode in modes {
            rows.push(OutputRow {
                filename: blank_filename(&config, "", n, mode.suffix()),
                position: config.blank_position,
                instrument_method: method_for(mode)?.to_owned(),
            });
        }
    }
    for n in 1..=config.opening_qc {
        for &mode in modes {
            rows.push(OutputRow {
                filename: build_filename(
                    &config.date,
                    &config.initials,
                    &config.batch,
                    &format!("{}_{:02}", qc_base, n),
                    mode.suffix(),
                ),
                position: config.qc_position,
                instrument_method: method_for(mode)?.to_owned(),
            });
        }
    }

    // --- MAIN ---
    let mut qc_counter = config.opening_qc;
    for entry in &main_entries {
        match entry {
            SequenceEntry::Sample {
                sample_id,
                position,
                ..
            } => {
                for &mode in modes {
                    rows.push(OutputRow {
                        filename: build_filename(
                            &config.date,
                            &config.initials,
                            &config.batch,
                            sample_id,
                            mode.suffix(),
                        ),
                        position: *position,
                        instrument_method: method_for(mode)?.to_owned(),
                    });
                }
            }
            SequenceEntry::InsertedQc { position } => {
                qc_counter += 1;
                let qc_id = format!("{}_{:02}", qc_base, qc_counter);
                for &mode in modes {
                    rows.push(OutputRow {
                        filename: build_filename(
                            &config.date,
                            &config.initials,
                            &config.batch,
                            &qc_id,
                            mode.suffix(),
                        ),
                        position: *position,
                        instrument_method: method_for(mode)?.to_owned(),
                    });
                }
            }
        }
    }

    // --- POST ---
    for n in 1..=config.post_blanks {
        for &mode in modes {
            rows.push(OutputRow {
                filename: blank_filename(&config, "post", n, mode.suffix()),
                position: config.blank_position,
                instrument_method: method_for(mode)?.to_owned(),
            });
        }
    }

    // --- STANDBY: once only, no polarity suffix, standby method ---
    if let Some(ref smethod) = standby_path {
        for _ in 0..config.standby_count {
            rows.push(OutputRow {
                filename: standby_filename(&config, ""),
                position: config.blank_position,
                instrument_method: smethod.clone(),
            });
        }
    }

    let output = render_rows(&rows);
    fs::write(&config.output, output)
        .with_context(|| format!("failed to write '{}'", config.output.display()))?;

    write_rack_sheet(&rows, &config.output, &config)?;

    if let Some(seed) = seed {
        let mut name = config.output.file_stem().unwrap_or_default().to_os_string();
        name.push("_seed.txt");
        let seed_path = config.output.with_file_name(name);
        fs::write(&seed_path, format!("{seed}\n"))
            .with_context(|| format!("failed to write seed file '{}'", seed_path.display()))?;
        eprintln!("seed: {seed}");
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn method_path_for_mode<'a>(
    mode: Mode,
    pos: Option<&'a str>,
    neg: Option<&'a str>,
) -> Result<&'a str> {
    match mode {
        Mode::Pos => pos.with_context(|| "missing positive method path"),
        Mode::Neg => neg.with_context(|| "missing negative method path"),
    }
}

// ---------------------------------------------------------------------------
// Sample loading (CSV or plain text)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct SampleCsvRow {
    sample_id: String,
    sample_type: String,
}

#[derive(Debug, Clone)]
struct SampleEntry {
    id: String,
    role: SampleRole,
}

/// Auto-detect format: `.csv` extension or `sample_id,sample_type` header → parse CSV;
/// anything else → plain text, one ID per line, all treated as Regular.
fn load_samples(path: &Path) -> Result<Vec<SampleEntry>> {
    let content = fs::read_to_string(path)
        .with_context(|| format!("failed to read samples file '{}'", path.display()))?;

    let has_csv_extension = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("csv"));
    let has_sample_csv_header = content
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .is_some_and(|line| line.eq_ignore_ascii_case("sample_id,sample_type"));

    if has_csv_extension || has_sample_csv_header {
        load_samples_csv_from_reader(content.as_bytes(), path)
    } else {
        Ok(load_samples_txt_content(&content))
    }
}

fn load_samples_csv_from_reader<R: std::io::Read>(
    reader: R,
    path: &Path,
) -> Result<Vec<SampleEntry>> {
    let mut reader = csv::Reader::from_reader(reader);
    load_samples_csv_reader(&mut reader, path)
}

fn load_samples_csv_reader<R: std::io::Read>(
    reader: &mut csv::Reader<R>,
    path: &Path,
) -> Result<Vec<SampleEntry>> {
    let mut entries = Vec::new();
    for row in reader.deserialize::<SampleCsvRow>() {
        let row = row.with_context(|| format!("bad row in '{}'", path.display()))?;
        let role = match row.sample_type.trim().to_ascii_lowercase().as_str() {
            "sample" => SampleRole::Regular,
            "blank" => SampleRole::Blank,
            "qc" => SampleRole::Qc,
            other => bail!(
                "unknown sample_type '{}' in '{}'; expected sample, blank, or QC",
                other,
                path.display()
            ),
        };
        let id = row.sample_id.trim().to_owned();
        if !id.is_empty() {
            entries.push(SampleEntry { id, role });
        }
    }
    Ok(entries)
}

fn load_samples_txt_content(content: &str) -> Vec<SampleEntry> {
    content
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|id| SampleEntry {
            id: id.to_owned(),
            role: SampleRole::Regular,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Main entry builder
// ---------------------------------------------------------------------------

fn build_main_entries(
    samples: &[SampleEntry],
    config: &GenerateConfig,
    seed: Option<u64>,
) -> (Vec<SequenceEntry>, String) {
    // Derive the QC base-id from the first QC row in the CSV; fall back to --qc-id.
    let qc_base = samples
        .iter()
        .find(|s| s.role == SampleRole::Qc)
        .map(|s| s.id.clone())
        .unwrap_or_else(|| config.qc_id.clone());

    let reserved = HashSet::from([config.qc_position, config.blank_position]);
    let mut allocator = PositionAllocator::new(config.start_rack, reserved);

    // Assign positions to regular samples in original order (logical rack fill)
    let mut blanks: Vec<SequenceEntry> = Vec::new();
    let mut qcs_opening: Vec<SequenceEntry> = Vec::new();
    let mut regulars: Vec<SequenceEntry> = Vec::new();

    for s in samples {
        match s.role {
            SampleRole::Blank => blanks.push(SequenceEntry::Sample {
                sample_id: s.id.clone(),
                position: config.blank_position,
            }),
            SampleRole::Qc => qcs_opening.push(SequenceEntry::Sample {
                sample_id: s.id.clone(),
                position: config.qc_position,
            }),
            SampleRole::Regular => regulars.push(SequenceEntry::Sample {
                sample_id: s.id.clone(),
                position: allocator.next(),
            }),
        }
    }

    // Randomize only the regular samples (positions travel with them)
    if let Some(seed) = seed {
        regulars.shuffle(&mut ChaCha8Rng::seed_from_u64(seed));
    }

    // Insert periodic QCs into the regular sample stream
    let regulars_with_qc = if config.qc_interval > 0 && config.qc_count > 0 {
        let mut out = Vec::with_capacity(regulars.len());
        let mut count = 0usize;
        for entry in regulars {
            out.push(entry);
            count += 1;
            if count.is_multiple_of(config.qc_interval) {
                for _ in 0..config.qc_count {
                    out.push(SequenceEntry::InsertedQc {
                        position: config.qc_position,
                    });
                }
            }
        }
        out
    } else {
        regulars
    };

    // Order: blanks first, then CSV QCs, then randomized samples (+periodic QC)
    let mut entries = blanks;
    entries.extend(qcs_opening);
    entries.extend(regulars_with_qc);

    (entries, qc_base)
}

/// `{date}_{initials}[_{batch}]_{sample_id}{suffix}`
fn build_filename(
    date: &str,
    initials: &str,
    batch: &str,
    sample_id: &str,
    suffix: &str,
) -> String {
    if batch.is_empty() {
        format!("{date}_{initials}_{sample_id}{suffix}")
    } else {
        format!("{date}_{initials}_{batch}_{sample_id}{suffix}")
    }
}

/// `{date}_{initials}_bk[_{batch}][_{qualifier}]_{n:02}{suffix}`
/// qualifier = "pre" | "post" | "" (opening blanks)
fn blank_filename(config: &GenerateConfig, qualifier: &str, n: usize, suffix: &str) -> String {
    let parts: Vec<&str> = [
        Some(config.date.as_str()),
        Some(config.initials.as_str()),
        Some("bk"),
        if config.batch.is_empty() {
            None
        } else {
            Some(config.batch.as_str())
        },
        if qualifier.is_empty() {
            None
        } else {
            Some(qualifier)
        },
    ]
    .into_iter()
    .flatten()
    .collect();

    format!("{}_{:02}{suffix}", parts.join("_"), n)
}

/// `{date}_{initials}_QC[_{batch}]_pre_{id}{suffix}`
fn ext_qc_filename(config: &GenerateConfig, id: &str, suffix: &str) -> String {
    format!(
        "{}_{}_{}_{id}{suffix}",
        config.date, config.initials, config.ext_qc_id
    )
}

/// `{date}_{initials}[_{batch}]_standby{suffix}`
fn standby_filename(config: &GenerateConfig, suffix: &str) -> String {
    build_filename(
        &config.date,
        &config.initials,
        &config.batch,
        "standby",
        suffix,
    )
}

fn write_rack_sheet(
    rows: &[OutputRow],
    sequence_output: &Path,
    config: &GenerateConfig,
) -> Result<()> {
    let prefix = format!("{}_{}_", config.date, config.initials);
    // Derive rack sheet path: same stem, _rack.csv suffix
    let stem = sequence_output
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy();
    let rack_path = sequence_output.with_file_name(format!("{stem}_rack.csv"));

    // Collect first label seen per position (strip _neg suffix for display)
    let mut seen: std::collections::HashMap<Position, String> = std::collections::HashMap::new();
    for row in rows {
        seen.entry(row.position).or_insert_with(|| {
            if row.position == config.blank_position {
                return config.blank_id.clone();
            }
            if row.position == config.qc_position {
                return config.qc_id.clone();
            }
            let base = row.filename.strip_suffix("_neg").unwrap_or(&row.filename);
            let label = base.strip_prefix(&prefix).unwrap_or(base);
            label.to_owned()
        });
    }

    // Sort positions by rack → row → column
    let mut entries: Vec<(Position, String)> = seen.into_iter().collect();
    entries.sort_by_key(|(pos, _)| pos.sort_key());

    let mut csv = String::from("Position,Rack,Sample\r\n");
    for (pos, label) in &entries {
        let rack_label = match pos.rack {
            Rack::G => "Green",
            Rack::R => "Red",
            Rack::Y => "Yellow",
            Rack::B => "Blue",
        };
        csv.push_str(&format!("{pos},{rack_label},{label}\r\n"));
    }

    fs::write(&rack_path, csv)
        .with_context(|| format!("failed to write rack sheet '{}'", rack_path.display()))?;

    eprintln!("rack sheet: {}", rack_path.display());
    Ok(())
}

fn render_rows(rows: &[OutputRow]) -> String {
    let mut writer = csv::WriterBuilder::new()
        .has_headers(false)
        .terminator(csv::Terminator::CRLF)
        .from_writer(Vec::new());

    writer
        .write_record(std::iter::once("Bracket Type=4").chain(std::iter::repeat_n("", 20)))
        .expect("writing to memory cannot fail");
    writer
        .write_record(HEADER_ROW.split(','))
        .expect("writing to memory cannot fail");

    for row in rows {
        let position = row.position.to_string();
        writer
            .write_record([
                "Unknown",
                row.filename.as_str(),
                "",
                XCALIBUR_DATA_PATH,
                row.instrument_method.as_str(),
                "",
                "",
                position.as_str(),
                "1",
                "",
                "0",
                "0",
                "0",
                "0",
                "",
                "",
                "",
                "",
                "",
                "",
                "",
            ])
            .expect("writing to memory cannot fail");
    }

    String::from_utf8(
        writer
            .into_inner()
            .expect("flushing memory-backed CSV writer cannot fail"),
    )
    .expect("CSV output is valid UTF-8")
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn base_config() -> GenerateConfig {
        GenerateConfig {
            samples_file: PathBuf::from("samples.txt"),
            batch: "study".to_string(),
            initials: "PMA".to_string(),
            date: "20260325".to_string(),
            methods_file: PathBuf::from("methods.csv"),
            method_pos: Some("pos_method".to_string()),
            method_neg: None,
            polarity: Polarity::Pos,
            start_rack: Rack::R,
            qc_position: Position::parse("G:B1").unwrap(),
            blank_position: Position::parse("G:F1").unwrap(),
            qc_id: "QC".to_string(),
            ext_qc_id: "MAPP_QC".to_string(),
            blank_id: "MAPP_Blank".to_string(),
            qc_count: 1,
            qc_interval: 0,
            randomize: false,
            seed: None,
            output: PathBuf::from("sequence.csv"),
            pre_blanks: 0,
            post_blanks: 0,
            ext_qc_file: None,
            opening_blanks: 0,
            opening_qc: 0,
            standby_method: None,
            standby_count: 1,
        }
    }

    #[test]
    fn bracket_line_has_21_fields() {
        let line = format!("Bracket Type=4{}", ",".repeat(20));
        assert_eq!(line.split(',').count(), 21);
    }

    #[test]
    fn allocator_skips_reserved_positions() {
        let reserved = HashSet::from([
            Position::parse("R:A1").unwrap(),
            Position::parse("R:A2").unwrap(),
        ]);
        let mut alloc = PositionAllocator::new(Rack::R, reserved);
        assert_eq!(alloc.next().to_string(), "R:A3");
        assert_eq!(alloc.next().to_string(), "R:A4");
    }

    #[test]
    fn qc_inserted_after_interval() {
        let mut config = base_config();
        config.qc_interval = 1;
        config.qc_count = 1;
        let ids = vec![
            SampleEntry {
                id: "01".into(),
                role: SampleRole::Regular,
            },
            SampleEntry {
                id: "02".into(),
                role: SampleRole::Regular,
            },
        ];
        let (entries, _) = build_main_entries(&ids, &config, None);
        assert!(
            matches!(&entries[0], SequenceEntry::Sample { position, .. } if position.to_string() == "R:A1")
        );
        assert!(
            matches!(&entries[1], SequenceEntry::InsertedQc { position } if position.to_string() == "G:B1")
        );
        assert!(
            matches!(&entries[2], SequenceEntry::Sample { position, .. } if position.to_string() == "R:A2")
        );
    }

    #[test]
    fn blank_filename_pre() {
        let config = base_config();
        assert_eq!(
            blank_filename(&config, "pre", 1, ""),
            "20260325_PMA_bk_study_pre_01"
        );
        assert_eq!(
            blank_filename(&config, "pre", 1, "_neg"),
            "20260325_PMA_bk_study_pre_01_neg"
        );
    }

    #[test]
    fn blank_filename_opening() {
        let config = base_config();
        assert_eq!(
            blank_filename(&config, "", 2, ""),
            "20260325_PMA_bk_study_02"
        );
    }

    #[test]
    fn blank_filename_post() {
        let config = base_config();
        assert_eq!(
            blank_filename(&config, "post", 1, ""),
            "20260325_PMA_bk_study_post_01"
        );
    }

    #[test]
    fn ext_qc_filename_format() {
        let config = base_config();
        assert_eq!(
            ext_qc_filename(&config, "001031", ""),
            "20260325_PMA_MAPP_QC_001031"
        );
        assert_eq!(
            ext_qc_filename(&config, "001031", "_neg"),
            "20260325_PMA_MAPP_QC_001031_neg"
        );
    }

    #[test]
    fn csv_sample_header_is_detected_without_csv_extension() {
        let content = "sample_id,sample_type\nmapp_02_33_01,sample\nmapp_02_33_BK_01,blank\nmapp_02_33_QC,QC\n";
        let path =
            std::env::temp_dir().join(format!("lcms-sequencer-samples-{}.txt", std::process::id()));
        fs::write(&path, content).unwrap();
        let entries = load_samples(&path).unwrap();
        fs::remove_file(&path).unwrap();

        assert_eq!(entries[0].id, "mapp_02_33_01");
        assert_eq!(entries[0].role, SampleRole::Regular);
        assert_eq!(entries[1].id, "mapp_02_33_BK_01");
        assert_eq!(entries[1].role, SampleRole::Blank);
        assert_eq!(entries[2].id, "mapp_02_33_QC");
        assert_eq!(entries[2].role, SampleRole::Qc);
    }

    #[test]
    fn output_rows_escape_commas_so_columns_stay_aligned() {
        let rows = vec![OutputRow {
            filename: "20260722_CVOL_mapp_02_33_19,sample".to_string(),
            position: Position::parse("R:C2").unwrap(),
            instrument_method: r"C:\Xcalibur\methods\Aria\20250319_PMA_C18_DDA_pos".to_string(),
        }];

        let output = render_rows(&rows);
        let mut reader = csv::ReaderBuilder::new()
            .has_headers(false)
            .from_reader(output.as_bytes());
        let records = reader
            .records()
            .collect::<Result<Vec<_>, csv::Error>>()
            .unwrap();

        assert_eq!(records[2].len(), 21);
        assert_eq!(
            records[2].get(1),
            Some("20260722_CVOL_mapp_02_33_19,sample")
        );
        assert_eq!(records[2].get(3), Some(XCALIBUR_DATA_PATH));
        assert_eq!(
            records[2].get(4),
            Some(r"C:\Xcalibur\methods\Aria\20250319_PMA_C18_DDA_pos")
        );
    }
}
