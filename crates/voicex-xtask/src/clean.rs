use super::*;

pub(super) fn clean(args: &[String]) -> Result<()> {
    let mut apply = false;
    let mut threshold = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--apply" if !apply => apply = true,
            "--if-over-gib" if threshold.is_none() => {
                let gib: f64 = args.next().context("missing GiB threshold")?.parse()?;
                ensure!(
                    gib.is_finite() && gib > 0.0,
                    "expected a positive GiB threshold"
                );
                threshold = Some(gib);
            }
            _ => bail!("invalid clean option: {arg}\n{HELP}"),
        }
    }

    // --no-deps returns only workspace members. Never clean the running xtask.
    let meta = metadata()?;
    let mut packages = Vec::new();
    for package in meta["packages"].as_array().context("packages")? {
        let name = package["name"].as_str().context("package name")?;
        if name != env!("CARGO_PKG_NAME") {
            packages.push(name);
        }
    }
    ensure!(!packages.is_empty(), "no workspace packages to clean");
    let command = || {
        let mut cmd = cargo("clean");
        cmd.args(["--offline", "--profile", "dev", "--color", "never"]);
        for name in &packages {
            cmd.args(["-p", name]);
        }
        cmd
    };
    println!("Dev/test artifacts in {}", meta["target_directory"]);
    if let Some(gib) = threshold {
        let preview = command().arg("--dry-run").output()?;
        let report = String::from_utf8(preview.stderr)?;
        eprint!("{report}");
        ensure!(preview.status.success(), "cargo clean preview failed");
        if estimated_gib(&report)? <= gib {
            println!("Skipping cleanup. Cargo estimates at most {gib} GiB.");
            return Ok(());
        }
    } else if !apply {
        return run(command().arg("--dry-run"));
    }
    if apply {
        run(&mut command())?;
    }
    Ok(())
}

// Cargo rounds its estimate and omits the size for an empty result.
fn estimated_gib(report: &str) -> Result<f64> {
    let summary = report
        .lines()
        .find_map(|line| line.trim().strip_prefix("Summary "))
        .context("missing Cargo clean summary")?;
    if matches!(summary, "0 files" | "0 directories") {
        return Ok(0.0);
    }
    let size = summary
        .rsplit_once(", ")
        .and_then(|(_, tail)| tail.strip_suffix(" total"))
        .context("unknown Cargo clean summary")?;
    for (power, unit) in ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"]
        .iter()
        .enumerate()
        .rev()
    {
        if let Some(number) = size.strip_suffix(unit) {
            let value = number.trim().parse::<f64>()?;
            ensure!(
                value.is_finite() && value >= 0.0,
                "invalid Cargo clean size"
            );
            return Ok(value * 1024_f64.powi(power as i32 - 3));
        }
    }
    bail!("unknown Cargo clean size: {size}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_threshold_uses_cargo_units() {
        assert_eq!(estimated_gib("  Summary 0 files").unwrap(), 0.0);
        assert_eq!(estimated_gib("Summary 2 files, 512MiB total").unwrap(), 0.5);
        assert_eq!(
            estimated_gib("Summary 10 files, 12.3GiB total").unwrap(),
            12.3
        );
        assert!(estimated_gib("Summary unexpected").is_err());
    }
}
