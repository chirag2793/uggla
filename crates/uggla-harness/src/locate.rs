//! Finds the programs a harness needs: where the person says they are, on `PATH`, and in the
//! places their installers use when those are not on the server's `PATH`.

use std::path::{Path, PathBuf};

use crate::acp::AcpError;
use crate::{find_on_path, home_dir};

/// Finds `name`: `given`, else the first of the variables `vars` that is set, else `PATH`, else the
/// first of `homes` (paths in the home folder) that is there.
///
/// Where the person named a program and it cannot be used, that is an error: running another one
/// instead would hide the mistake.
pub(crate) fn find(
    given: Option<&Path>,
    vars: &[&str],
    name: &str,
    homes: &[&str],
) -> Result<Option<PathBuf>, AcpError> {
    if let Some(path) = given {
        return named(path, "the path given for it").map(Some);
    }
    for var in vars {
        let Some(value) = std::env::var_os(var).filter(|v| !v.to_string_lossy().trim().is_empty())
        else {
            continue;
        };
        let text = value.to_string_lossy();
        return named(Path::new(text.trim()), var).map(Some);
    }
    if let Some(found) = find_on_path(name) {
        return Ok(Some(found));
    }
    let home = home_dir();
    Ok(homes
        .iter()
        .filter_map(|h| Some(home.as_ref()?.join(h)))
        .find(|p| unusable(p).is_none()))
}

fn named(path: &Path, by: &str) -> Result<PathBuf, AcpError> {
    // Only a name, as in `AGY_BIN=agy`.
    let found = match path.to_str() {
        Some(name) if path.components().count() == 1 && !path.is_absolute() => {
            find_on_path(name).unwrap_or_else(|| path.into())
        }
        _ => path.into(),
    };
    match unusable(&found) {
        None => Ok(std::path::absolute(&found).unwrap_or(found)),
        Some(why) => Err(AcpError::Setup(format!(
            "{by} says {}, which {why}. Correct it or leave it out, and restart Uggla.",
            path.display()
        ))),
    }
}

/// Why `path` cannot be run, if it cannot.
fn unusable(path: &Path) -> Option<&'static str> {
    let Ok(meta) = std::fs::metadata(path) else {
        return Some("does not exist");
    };
    if !meta.is_file() {
        return Some("is not a file");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if meta.permissions().mode() & 0o111 == 0 {
            return Some("is not a program that can be run");
        }
    }
    None
}

/// What must be readable for `program` to run: itself, what it links to, and the npm packages it
/// is part of or lies beside.
pub(crate) fn needed_by(program: &Path) -> Vec<PathBuf> {
    let mut out = vec![program.to_path_buf()];
    if let Some(beside) = program.parent().map(|d| d.join("node_modules"))
        && beside.is_dir()
    {
        out.push(beside);
    }
    if let Ok(real) = program.canonicalize() {
        let package = real
            .ancestors()
            .filter(|a| a.file_name().is_some_and(|n| n == "node_modules"))
            .last()
            .map(Path::to_path_buf);
        out.push(package.unwrap_or(real));
    }
    out
}

/// The `node` that `program` needs and would not find on `PATH`, if it is a Node script.
pub(crate) fn node_for(program: &Path) -> Result<Option<PathBuf>, AcpError> {
    if !is_node_script(program) || find_on_path("node").is_some() {
        return Ok(None);
    }
    let mut places: Vec<PathBuf> = Vec::new();
    // npm puts a program beside the `node` it belongs to.
    places.extend(program.parent().map(|d| d.join("node")));
    if let Ok(real) = program.canonicalize() {
        let packages = real.ancestors().filter(|a| a.ends_with("lib/node_modules"));
        places.extend(packages.filter_map(|p| Some(p.parent()?.parent()?.join("bin/node"))));
    }
    if let Some(home) = home_dir() {
        places.extend([".local/bin/node", ".volta/bin/node"].map(|p| home.join(p)));
        places.extend(nvm_nodes(&home));
    }
    places.extend(
        [
            "/usr/local/bin/node",
            "/opt/homebrew/bin/node",
            "/usr/bin/node",
        ]
        .map(PathBuf::from),
    );
    places
        .into_iter()
        .find(|p| unusable(p).is_none())
        .map(Some)
        .ok_or_else(|| {
            AcpError::Setup(format!(
                "{} needs Node.js, and there is no `node` on the server's PATH or in the usual \
                 places.",
                program.display()
            ))
        })
}

fn is_node_script(program: &Path) -> bool {
    use std::io::Read as _;
    let mut first = Vec::new();
    std::fs::File::open(program).is_ok_and(|f| f.take(128).read_to_end(&mut first).is_ok())
        && first.starts_with(b"#!")
        && first
            .split(|b| *b == b'\n')
            .next()
            .is_some_and(|l| String::from_utf8_lossy(l).contains("node"))
}

/// Every `node` that nvm installed, the newest first.
fn nvm_nodes(home: &Path) -> Vec<PathBuf> {
    let Ok(dir) = std::fs::read_dir(home.join(".nvm/versions/node")) else {
        return Vec::new();
    };
    let mut found: Vec<(Vec<u32>, PathBuf)> = dir
        .flatten()
        .map(|e| {
            let version = e
                .file_name()
                .to_string_lossy()
                .trim_start_matches('v')
                .to_string();
            let version = version.split('.').map(|n| n.parse().unwrap_or(0)).collect();
            (version, e.path().join("bin/node"))
        })
        .collect();
    found.sort();
    found.into_iter().rev().map(|(_, p)| p).collect()
}

/// `PATH` with the folder of `program` at the end.
pub(crate) fn path_with(program: &Path) -> Option<String> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs = std::env::split_paths(&path).chain(program.parent().map(Path::to_path_buf));
    std::env::join_paths(dirs).ok()?.into_string().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_node_of_nvm_comes_first() {
        let home = tempfile::tempdir().unwrap();
        for v in ["v9.11.2", "v22.3.0", "v22.12.0"] {
            std::fs::create_dir_all(home.path().join(".nvm/versions/node").join(v)).unwrap();
        }
        let found = nvm_nodes(home.path());
        let names: Vec<_> = found
            .iter()
            .map(|p| p.iter().rev().nth(2).unwrap().to_str().unwrap())
            .collect();
        assert_eq!(names, ["v22.12.0", "v22.3.0", "v9.11.2"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_program_in_an_npm_package_needs_all_the_packages() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let package = root.join("lib/node_modules/@x/agent/node_modules/y");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::write(package.join("main.js"), "#!/usr/bin/env node\n").unwrap();
        std::os::unix::fs::symlink(package.join("main.js"), root.join("bin/agent")).unwrap();
        assert_eq!(
            needed_by(&root.join("bin/agent")),
            [root.join("bin/agent"), root.join("lib/node_modules")]
        );
        assert!(is_node_script(&root.join("bin/agent")));
    }
}
