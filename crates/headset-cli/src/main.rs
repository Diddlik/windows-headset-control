use anyhow::Result;
use clap::Parser;
use headset_cli::{cli, cmd, redact::Redactor};

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("HEADSETCTL_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_writer(std::io::stderr)
        .init();

    let args = cli::Cli::parse();
    let r = Redactor::new(args.include_sensitive);
    headset_cli::set_preferred_device(args.device.clone());

    #[cfg(windows)]
    let backend = headset_device::WindowsHidBackend::new();
    #[cfg(not(windows))]
    compile_error!("headsetctl targets Windows only");

    let out = match &args.command {
        cli::Command::List(a) => cmd::list::run(&backend, a, &r, args.json)?,
        cli::Command::Inspect(a) => cmd::inspect::run(&backend, a, &r, args.json)?,
        cli::Command::Probe(a) => cmd::probe::run(&backend, a, &r, args.json)?,
        cli::Command::Get(a) => cmd::params::run_get(&backend, a, args.json)?,
        cli::Command::Set(a) => cmd::params::run_set(&backend, a, args.json)?,
        cli::Command::Noise(a) => cmd::params::run_noise(&backend, a, args.json)?,
        cli::Command::Eq(a) => cmd::params::run_eq(&backend, a, args.json)?,
        cli::Command::Param(a) => cmd::params::run_param(&backend, a, args.json)?,
        cli::Command::Watch(a) => cmd::params::run_watch(&backend, a, args.json)?,
        cli::Command::Status(a) => cmd::status::run_status(&backend, a, args.json)?,
        cli::Command::Apply(a) => cmd::status::run_apply(&backend, a, args.json)?,
    };
    print!("{out}");
    Ok(())
}
