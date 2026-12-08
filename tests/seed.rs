use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

const PROFILE: &str = "initials = 'CVOL'\nmethod_pos = 'C18_DDA_pos'\nmethod_neg = 'C18_DDA_neg'\n";

struct ExampleRun(PathBuf);

impl ExampleRun {
    fn new(profile_settings: &str) -> Self {
        let directory = std::env::temp_dir().join(format!(
            "lcms-sequencer-seed-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir(&directory).unwrap();
        let example = Self(directory);
        fs::write(
            example.0.join("profile.toml"),
            format!("{PROFILE}{profile_settings}"),
        )
        .unwrap();
        example
    }

    fn generate(&self, name: &str, arguments: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_lcms-sequencer"))
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .args([
                "generate",
                "--samples",
                "samples_example.csv",
                "--date",
                "20260325",
                "--config",
            ])
            .arg(self.0.join("profile.toml"))
            .arg("--output")
            .arg(self.0.join(format!("{name}.csv")))
            .args(arguments)
            .output()
            .unwrap()
    }

    fn output_bytes(&self, name: &str) -> (Vec<u8>, Vec<u8>) {
        (
            fs::read(self.0.join(format!("{name}.csv"))).unwrap(),
            fs::read(self.0.join(format!("{name}_rack.csv"))).unwrap(),
        )
    }

    fn recorded_seed(&self, name: &str, output: Output) -> u64 {
        let stderr = successful_stderr(output);
        let seed: u64 = stderr
            .lines()
            .find_map(|line| line.strip_prefix("seed: "))
            .unwrap_or_else(|| panic!("no seed reported in {stderr}"))
            .parse()
            .unwrap();
        assert_eq!(
            fs::read(self.0.join(format!("{name}_seed.txt"))).unwrap(),
            format!("{seed}\n").as_bytes()
        );
        seed
    }
}

impl Drop for ExampleRun {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn successful_stderr(output: Output) -> String {
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{stderr}");
    stderr
}

#[test]
fn same_seed_replays_the_sequence_and_rack_in_each_polarity() {
    let example = ExampleRun::new("");
    for polarity in ["pos", "neg", "both"] {
        let arguments = ["--randomize", "--seed", "7", "--polarity", polarity];
        for name in ["first.run", "replay.run"] {
            assert_eq!(
                example.recorded_seed(name, example.generate(name, &arguments)),
                7
            );
        }
        assert_eq!(
            example.output_bytes("first.run"),
            example.output_bytes("replay.run")
        );
    }

    successful_stderr(example.generate(
        "different",
        &["--randomize", "--seed", "8", "--polarity", "both"],
    ));
    let (original_sequence, original_rack) = example.output_bytes("first.run");
    let (different_sequence, different_rack) = example.output_bytes("different");
    assert_ne!(original_sequence, different_sequence);
    assert_eq!(original_rack, different_rack);
}

#[test]
fn generated_seed_can_be_replayed() {
    let example = ExampleRun::new("randomize = true\n");
    let seed = example.recorded_seed("automatic", example.generate("automatic", &[]));
    successful_stderr(example.generate("replay", &["--seed", &seed.to_string()]));
    assert_eq!(
        example.output_bytes("automatic"),
        example.output_bytes("replay")
    );
}

#[test]
fn ordered_runs_write_no_seed_and_refuse_a_seed_flag() {
    let example = ExampleRun::new("");
    let stderr = successful_stderr(example.generate("ordered", &[]));
    assert!(!stderr.lines().any(|line| line.starts_with("seed: ")));
    assert!(!example.0.join("ordered_seed.txt").exists());

    let rejected = example.generate("rejected", &["--seed", "7"]);
    assert!(!rejected.status.success());
    let stderr = String::from_utf8(rejected.stderr).unwrap();
    assert!(stderr.contains("--seed requires randomization"), "{stderr}");
    assert!(!example.0.join("rejected.csv").exists());
    assert!(!example.0.join("rejected_seed.txt").exists());
}

#[test]
fn flag_overrides_profile_seed() {
    let example = ExampleRun::new("randomize = true\nseed = 7\n");
    assert_eq!(
        example.recorded_seed("profile", example.generate("profile", &[])),
        7
    );
    assert_eq!(
        example.recorded_seed(
            "flag",
            example.generate("flag", &["--seed", "18446744073709551615"])
        ),
        u64::MAX
    );
    assert_ne!(
        example.output_bytes("profile").0,
        example.output_bytes("flag").0
    );

    let quoted = ExampleRun::new("randomize = true\nseed = '18446744073709551615'\n");
    assert_eq!(
        quoted.recorded_seed("profile", quoted.generate("profile", &[])),
        u64::MAX
    );
    assert_eq!(example.output_bytes("flag"), quoted.output_bytes("profile"));
}
