# lcms-sequencer

[![Checks](https://github.com/mapp-metabolomics-unit/lcms-sequencer/actions/workflows/check.yml/badge.svg?branch=main)](https://github.com/mapp-metabolomics-unit/lcms-sequencer/actions/workflows/check.yml)

A Rust CLI that generates Xcalibur LCMS sequence list CSV files for Thermo Scientific instruments.

## Install

### Prerequisites — install Rust

**macOS / Linux**
```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
# restart your terminal, then verify:
rustc --version
```

**Windows**
1. Download and run **rustup-init.exe** from [rustup.rs](https://rustup.rs)
2. Accept the defaults (installs MSVC build tools automatically if needed)
3. Open a new **Command Prompt** or **PowerShell** and verify:
```
rustc --version
```

---

### Build from source

**macOS / Linux**
```bash
git clone <repo-url>
cd lcms-sequencer
cargo build --release
# binary: target/release/lcms-sequencer
```

To install globally (adds to `~/.cargo/bin`, already in PATH after rustup):
```bash
cargo install --path .
lcms-sequencer --help
```

**Windows** (Command Prompt or PowerShell)
```
git clone <repo-url>
cd lcms-sequencer
cargo build --release
# binary: target\release\lcms-sequencer.exe
```

To install globally (adds to `%USERPROFILE%\.cargo\bin`, already in PATH after rustup):
```
cargo install --path .
lcms-sequencer --help
```

> **Tip (Windows):** place `lcms-sequencer.exe` in any folder that is on your `PATH`,
> or run it directly from the project folder with `.\target\release\lcms-sequencer.exe`.

---

## Quick start

### With a profile (recommended)

Set up `lcms-sequencer.toml` once (see [Profile](#profile-toml) below), then each run is just:

```bash
lcms-sequencer generate --samples samples_example.txt
```

### Without a profile

```bash
lcms-sequencer generate \
  --samples samples_example.txt \
  --initials CVOL \
  --method-pos C18_DDA_pos \
  --output sequence.csv
```

---

## Profile (TOML)

A profile captures everything that stays constant for your lab or instrument setup.
CLI flags always override profile values.

**Auto-detection**: if `lcms-sequencer.toml` exists in the current directory it is loaded automatically. Use `--config` to point to a different file.

```toml
# lcms-sequencer.toml

initials       = "CVOL"
methods_file   = "methods.csv"

polarity       = "both"          # "pos", "neg", or "both"
method_pos     = "C18_DDA_pos"
method_neg     = "C18_DDA_neg"

start_rack     = "R"             # starting rack: G, R, Y, or B
qc_position    = "G:B1"         # fixed well for internal QC
blank_position = "G:F1"         # fixed well for blanks

qc_id          = "QC"
qc_interval    = 10              # insert QC every N samples (0 = off)
qc_count       = 1               # injections per QC block
randomize      = true
seed           = 7               # optional, quote values above 9223372036854775807

# Sequence framing
pre_blanks     = 2
ext_qc_file    = "ext_qc.csv"
opening_blanks = 1
opening_qc     = 4
post_blanks    = 2
standby_method = "standby_wash"
standby_count  = 1

output         = "sequence.csv"
```

---

## Concepts

### Sample IDs

Plain text file, one ID per line. Each ID becomes the sample identifier in the output filename:

```
mapp_02_27_01
mapp_02_27_02
bk
QC_01
```

Special IDs:
- `bk` / `blank` → placed at `--blank-position` (default `G:F1`)
- Any ID matching `--qc-id` prefix (default `QC`) → placed at `--qc-position` (default `G:B1`)

### Filename convention

```
{YYYYMMDD}_{INITIALS}[_{BATCH}]_{SAMPLE_ID}[_neg]
```

| Context | Example filename |
|---------|-----------------|
| Regular sample | `20260325_CVOL_mapp_02_27_01` |
| Regular sample (neg) | `20260325_CVOL_mapp_02_27_01_neg` |
| Auto-inserted QC #3 | `20260325_CVOL_mapp_02_27_QC_03` |
| Pre-batch blank 1 | `20260325_CVOL_bk_mapp_02_27_pre_01` |
| Opening blank 1 | `20260325_CVOL_bk_mapp_02_27_01` |
| Post-batch blank 1 | `20260325_CVOL_bk_mapp_02_27_post_01` |
| External QC 001031 | `20260325_CVOL_QC_mapp_02_27_pre_001031` |
| Standby | `20260325_CVOL_mapp_02_27_standby` |

### Sequence structure

```
┌────────────────────────────────────────────┐
│  PRE  (per mode)                           │
│    --pre-blanks × blank                    │
│    external QC list  (from ext_qc.csv)     │
├────────────────────────────────────────────┤
│  OPENING  (per mode)                       │
│    --opening-blanks × blank                │
│    --opening-qc × internal QC              │
├────────────────────────────────────────────┤
│  MAIN  (per mode)                          │
│    samples [randomized]                    │
│    + periodic QC every --qc-interval rows  │
│    QC counter continues from opening       │
├────────────────────────────────────────────┤
│  POST  (per mode)                          │
│    --post-blanks × blank                   │
│    --standby-count × standby injection     │
└────────────────────────────────────────────┘
```

For `--polarity both`: each section runs pos block first, then neg block.

### Racks

Four racks: **G** (Green), **R** (Red), **Y** (Yellow), **B** (Blue).
Each has 54 positions: rows A–F × columns 1–9, filled row-major (A1 … A9, B1 … F9).
Racks advance automatically: G → R → Y → B.
Blank and QC wells are **fixed** — they never consume sequential slots.

With `--randomize`: positions are assigned in input order first (easy to load the rack),
then the sample↔position pairs are shuffled together.

To reproduce a randomized sequence and rack sheet, use the seed printed to standard error and saved in `<stem>_seed.txt` with `--seed` and the same inputs and settings, including `--date`.

### Methods file

```csv
name,path,polarity
C18_DDA_pos,C:\Xcalibur\methods\Aria\20250319_PMA_C18_DDA_pos,pos
C18_DDA_neg,C:\Xcalibur\methods\Aria\20250319_PMA_C18_DDA_neg,neg
standby_wash,C:\Xcalibur\methods\Aria\standby,any
```

`polarity` values: `pos`, `neg`, `any` (for standby/wash methods).

### External QC file

Fixed reference samples injected at the start of every run:

```csv
id,position
001031,G:A1
001032,G:A2
```

---

## All options

```
lcms-sequencer generate [OPTIONS] --samples <FILE>

Run-specific (no profile equivalent):
  --samples <FILE>      Sample ID list (required)
  --batch <STR>         Batch/study name prefix in filenames
  --date <YYYYMMDD>     Override date (default: today)
  --config <FILE>       TOML profile path (default: lcms-sequencer.toml if present)

Identity & methods:
  --initials <STR>      User initials
  --methods-file <FILE> Methods CSV (default: methods.csv)
  --method-pos <NAME>   Positive-mode method name
  --method-neg <NAME>   Negative-mode method name
  --polarity <MODE>     pos | neg | both (default: pos)

Rack layout:
  --start-rack <RACK>       G | R | Y | B (default: R)
  --qc-position <WELL>      Fixed QC well (default: G:B1)
  --blank-position <WELL>   Fixed blank well (default: G:F1)

Periodic QC:
  --qc-id <STR>         QC filename prefix (default: QC)
  --qc-count <N>        Injections per QC block (default: 1)
  --qc-interval <N>     Insert QC every N samples; 0 = off (default: 0)
  --randomize           Shuffle sample↔position pairs
  --seed <u64>         Seed for --randomize (default: generated and recorded)

Sequence framing:
  --pre-blanks <N>      Blanks before external QC (default: 0)
  --ext-qc-file <FILE>  External QC CSV (id,position)
  --opening-blanks <N>  Blanks after ext QC (default: 0)
  --opening-qc <N>      Internal QC at batch open (default: 0)
  --post-blanks <N>     Blanks after samples (default: 0)
  --standby-method <N>  Standby method name
  --standby-count <N>   Standby injections (default: 1)

  --output <FILE>       Output CSV (default: sequence.csv)
```

---

## Output format

Compatible with Xcalibur Sequence Editor — no quoting, CRLF line endings:

```
Bracket Type=4,,,,,,,,,,,,,,,,,,,,
Sample Type,File Name,Sample ID,Path,Instrument Method,...
Unknown,20260325_CVOL_mapp_02_27_01,,C:\Xcalibur\data,C:\Xcalibur\methods\...,,,R:A1,1,,0,0,0,0,,,,,,,
```
