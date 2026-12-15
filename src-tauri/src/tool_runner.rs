//! Optional CLI launchers stored under CC Switch's device-local data directory.
//!
//! User-facing Claude/Codex terminal sessions use these runners. Claude managed-account login
//! also uses the Claude runner so a wrapper can initialize that account directory before the CLI
//! reads or writes its device identity. Quota refreshes, version checks, installation, and
//! upgrades keep invoking the original tools directly.

#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::io::ErrorKind;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;

const SUPPORTED_TOOLS: [&str; 2] = ["claude", "codex"];

fn supports_runner(tool: &str) -> bool {
    SUPPORTED_TOOLS.contains(&tool)
}

#[cfg(unix)]
fn runner_path(config_dir: &Path, tool: &str) -> PathBuf {
    config_dir.join("runner").join(format!("{tool}.sh"))
}

/// Resolve an interactive tool to its optional runner.
///
/// A missing runner falls back to the original command. Once a runner path exists, an invalid
/// target is an error instead of silently bypassing the user's intended wrapper.
fn resolve_program_in(config_dir: &Path, tool: &str) -> Result<String, String> {
    if !supports_runner(tool) {
        return Ok(tool.to_string());
    }

    #[cfg(not(unix))]
    {
        let _ = config_dir;
        return Ok(tool.to_string());
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let runner = runner_path(config_dir, tool);
        match fs::symlink_metadata(&runner) {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(tool.to_string()),
            Err(error) => {
                return Err(format!(
                    "无法检查 {tool} 启动运行器 {}: {error}",
                    runner.display()
                ));
            }
        }

        let metadata = fs::metadata(&runner).map_err(|error| {
            format!(
                "{tool} 启动运行器无效或符号链接目标不存在 {}: {error}",
                runner.display()
            )
        })?;
        if !metadata.is_file() {
            return Err(format!(
                "{tool} 启动运行器不是普通文件: {}",
                runner.display()
            ));
        }
        if metadata.permissions().mode() & 0o111 == 0 {
            return Err(format!(
                "{tool} 启动运行器不可执行，请先运行 chmod +x '{}'",
                runner.display()
            ));
        }

        Ok(runner.to_string_lossy().into_owned())
    }
}

pub(crate) fn resolve_interactive_program(tool: &str) -> Result<String, String> {
    resolve_program_in(&crate::config::get_app_config_dir(), tool)
}

/// Resolve a runner for non-terminal user actions such as Claude account login.
pub(crate) fn resolve_program(tool: &str) -> Result<String, String> {
    resolve_program_in(&crate::config::get_app_config_dir(), tool)
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

/// Replace the first command word in a generated Claude/Codex resume command at launch time.
/// Commands for every other tool, and text merely beginning with a similar name, are untouched.
fn rewrite_interactive_command_in(config_dir: &Path, command: &str) -> Result<String, String> {
    let leading_len = command.len() - command.trim_start().len();
    let leading = &command[..leading_len];
    let trimmed = &command[leading_len..];

    for tool in SUPPORTED_TOOLS {
        let Some(remainder) = trimmed.strip_prefix(tool) else {
            continue;
        };
        if !remainder.is_empty() && !remainder.chars().next().is_some_and(char::is_whitespace) {
            continue;
        }

        let program = resolve_program_in(config_dir, tool)?;
        if program == tool {
            return Ok(command.to_string());
        }
        return Ok(format!("{leading}{}{remainder}", shell_quote(&program)));
    }

    Ok(command.to_string())
}

pub(crate) fn rewrite_interactive_command(command: &str) -> Result<String, String> {
    rewrite_interactive_command_in(&crate::config::get_app_config_dir(), command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn write_runner(config_dir: &Path, tool: &str, mode: u32) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;

        let path = runner_path(config_dir, tool);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "#!/bin/sh\nexec true \"$@\"\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    #[test]
    fn missing_runner_falls_back_to_original_tool() {
        let config = tempfile::tempdir().unwrap();
        assert_eq!(
            resolve_program_in(config.path(), "claude").unwrap(),
            "claude"
        );
        assert_eq!(resolve_program_in(config.path(), "codex").unwrap(), "codex");
        assert_eq!(
            resolve_program_in(config.path(), "gemini").unwrap(),
            "gemini"
        );
    }

    #[cfg(unix)]
    #[test]
    fn executable_runner_is_selected() {
        let config = tempfile::tempdir().unwrap();
        let claude = write_runner(config.path(), "claude", 0o700);
        let codex = write_runner(config.path(), "codex", 0o755);
        assert_eq!(
            resolve_program_in(config.path(), "claude").unwrap(),
            claude.to_string_lossy()
        );
        assert_eq!(
            resolve_program_in(config.path(), "codex").unwrap(),
            codex.to_string_lossy()
        );
    }

    #[cfg(unix)]
    #[test]
    fn existing_invalid_runner_is_an_error() {
        let config = tempfile::tempdir().unwrap();
        let path = write_runner(config.path(), "claude", 0o600);
        let error = resolve_program_in(config.path(), "claude").unwrap_err();
        assert!(error.contains("不可执行"));
        assert!(error.contains(&path.to_string_lossy().to_string()));

        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(resolve_program_in(config.path(), "claude")
            .unwrap_err()
            .contains("不是普通文件"));
    }

    #[cfg(unix)]
    #[test]
    fn command_rewrite_quotes_runner_and_matches_only_the_tool_word() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config with ' quote");
        let runner = write_runner(&config, "claude", 0o700);
        let codex_runner = write_runner(&config, "codex", 0o700);
        let expected = format!("{} --resume abc", shell_quote(&runner.to_string_lossy()));

        assert_eq!(
            rewrite_interactive_command_in(&config, "claude --resume abc").unwrap(),
            expected
        );
        assert_eq!(
            rewrite_interactive_command_in(&config, "  claude --resume abc").unwrap(),
            format!("  {expected}")
        );
        assert_eq!(
            rewrite_interactive_command_in(&config, "claudex --resume abc").unwrap(),
            "claudex --resume abc"
        );
        assert_eq!(
            rewrite_interactive_command_in(&config, "codex resume abc").unwrap(),
            format!(
                "{} resume abc",
                shell_quote(&codex_runner.to_string_lossy())
            )
        );
        assert_eq!(resolve_program_in(&config, "claudex").unwrap(), "claudex");
    }
}
