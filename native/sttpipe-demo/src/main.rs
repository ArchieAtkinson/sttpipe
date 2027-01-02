use std::env;
use std::fs;
use std::path::PathBuf;
use std::process;

use sttpipe_demo::export::{encode_with_ffmpeg, export_gif};
use sttpipe_demo::frame::FrameRenderer;
use sttpipe_demo::leader::export_leader_gif;
use sttpipe_demo::scenario::Timeline;

const USAGE: &str = "\
Usage: sttpipe-demo <scenario.json> <output.gif> [--width N] [--height N]
       sttpipe-demo --leader <output.gif>

Renders a scripted demo and encodes it as a GIF with ffmpeg.
With --leader it renders the leader palette growing out of the overlay pill.

Options:
  --leader     render the leader palette demo instead of a scenario
  --width N    override the scenario canvas width
  --height N   override the scenario canvas height
  -h, --help   show this help
";

#[derive(Debug, PartialEq, Eq)]
struct Options {
    scenario: PathBuf,
    output: PathBuf,
    width: Option<u32>,
    height: Option<u32>,
}

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Help,
    Run(Options),
    Leader(PathBuf),
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(1);
    }
}

fn run() -> Result<(), String> {
    match parse_args(env::args().skip(1))? {
        Command::Help => {
            print!("{USAGE}");
            Ok(())
        }
        Command::Run(options) => {
            let json = fs::read_to_string(&options.scenario).map_err(|error| {
                format!(
                    "cannot read scenario {}: {error}",
                    options.scenario.display()
                )
            })?;
            let timeline =
                Timeline::from_json(&json)?.with_dimensions(options.width, options.height)?;
            let frame_count = timeline.frame_count();
            let renderer = FrameRenderer::new(timeline)?;
            export_gif(&renderer, &options.output, &encode_with_ffmpeg)?;
            println!("wrote {} ({frame_count} frames)", options.output.display());
            Ok(())
        }
        Command::Leader(output) => {
            export_leader_gif(&output, &encode_with_ffmpeg)?;
            println!("wrote {}", output.display());
            Ok(())
        }
    }
}

fn parse_args<I>(args: I) -> Result<Command, String>
where
    I: IntoIterator<Item = String>,
{
    let mut args = args.into_iter();
    let mut positional = Vec::new();
    let mut width = None;
    let mut height = None;
    let mut leader = false;

    while let Some(argument) = args.next() {
        match argument.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "--leader" => leader = true,
            "--width" => {
                width = Some(parse_dimension(&mut args, "--width")?);
            }
            "--height" => {
                height = Some(parse_dimension(&mut args, "--height")?);
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option `{other}`\n\n{USAGE}"));
            }
            _ => positional.push(PathBuf::from(argument)),
        }
    }

    if leader {
        if positional.len() != 1 {
            return Err(format!(
                "--leader takes only the output GIF path\n\n{USAGE}"
            ));
        }
        return Ok(Command::Leader(positional.remove(0)));
    }

    if positional.len() < 2 {
        return Err(format!("missing output GIF path\n\n{USAGE}"));
    }
    if positional.len() > 2 {
        return Err(format!(
            "unexpected argument `{}`\n\n{USAGE}",
            positional[2].display()
        ));
    }

    Ok(Command::Run(Options {
        scenario: positional.remove(0),
        output: positional.remove(0),
        width,
        height,
    }))
}

fn parse_dimension(args: &mut impl Iterator<Item = String>, option: &str) -> Result<u32, String> {
    let value = args
        .next()
        .ok_or_else(|| format!("{option} needs a positive number"))?;
    let parsed: u32 = value
        .parse()
        .map_err(|_| format!("{option} must be a positive number, got `{value}`"))?;
    if parsed == 0 {
        return Err(format!("{option} must be a positive number, got 0"));
    }
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_scenario_output_and_optional_canvas_overrides() {
        let command = parse_args([
            "scenario.json".to_string(),
            "demo.gif".to_string(),
            "--width".to_string(),
            "800".to_string(),
            "--height".to_string(),
            "450".to_string(),
        ])
        .unwrap();
        let Command::Run(options) = command else {
            panic!("expected a run command");
        };
        assert_eq!(options.scenario, PathBuf::from("scenario.json"));
        assert_eq!(options.output, PathBuf::from("demo.gif"));
        assert_eq!(options.width, Some(800));
        assert_eq!(options.height, Some(450));
    }

    #[test]
    fn help_is_a_successful_action() {
        assert!(matches!(
            parse_args(["--help".to_string()]),
            Ok(Command::Help)
        ));
    }

    #[test]
    fn rejects_missing_or_invalid_arguments() {
        let error = parse_args(["scenario.json".to_string()]).unwrap_err();
        assert!(error.contains("output"), "{error}");

        let error = parse_args([
            "scenario.json".to_string(),
            "demo.gif".to_string(),
            "--width".to_string(),
            "0".to_string(),
        ])
        .unwrap_err();
        assert!(error.contains("width"), "{error}");

        let error = parse_args([
            "scenario.json".to_string(),
            "demo.gif".to_string(),
            "--wat".to_string(),
        ])
        .unwrap_err();
        assert!(error.contains("--wat"), "{error}");
    }
}
