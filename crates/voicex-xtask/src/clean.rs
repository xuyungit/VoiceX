use super::*;

pub(super) fn clean(args: &[String]) -> Result<()> {
    let mut dry_run = false;
    let mut profile = None;
    let mut cmd = cargo("clean");
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        match arg {
            "--dry-run" | "-n" => dry_run = true,
            "--verbose" | "-v" => {
                cmd.arg("--verbose");
            }
            "--release" | "-r" if profile.is_none() => profile = Some("release"),
            "--profile" if profile.is_none() => match args.next() {
                Some(name @ ("dev" | "release")) => profile = Some(name),
                _ => bail!("expected --profile dev or --profile release"),
            },
            "--help" | "-h" => {
                println!("{HELP}");
                return Ok(());
            }
            _ => bail!("invalid clean option: {arg}\n{HELP}"),
        }
    }
    if let Some(name) = profile {
        cmd.args(["--profile", name]);
    }
    if dry_run {
        cmd.arg("--dry-run");
    }

    // Windows locks the running xtask. Move it out of Cargo's way until exit.
    #[cfg(windows)]
    if !dry_run {
        let target = Project::load()?.target;
        let dir = match profile {
            Some("dev") => target.join("debug"),
            Some(name) => target.join(name),
            None => target,
        };
        if dir.try_exists()?
            && env::current_exe()?
                .canonicalize()?
                .starts_with(dir.canonicalize()?)
        {
            self_replace::self_delete_outside_path(&dir)
                .context("moving the running xtask out of the build directory")?;
        }
    }
    run(&mut cmd)
}
