//! `agent new`: writes the project in `contracts/agent-project/`, whole,
//! into a folder of the developer's, with the session image they name.
//!
//! The project is built into this program, so what `agent new` writes is
//! the example the formats' pages show, and the tests read.

use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

use platform_core::json::Json;

use crate::definition;
use crate::plain_files;
use crate::project::Project;

/// Each file of the project, by where it goes in the folder.
const FILES: [(&str, &str); 6] = [
    (
        "agent.json",
        include_str!("../../../contracts/agent-project/agent.json"),
    ),
    (
        "instructions.md",
        include_str!("../../../contracts/agent-project/instructions.md"),
    ),
    (
        "tasks.json",
        include_str!("../../../contracts/agent-project/tasks.json"),
    ),
    (
        "policy.json",
        include_str!("../../../contracts/agent-project/policy.json"),
    ),
    (
        "contracts/look_up_order.json",
        include_str!("../../../contracts/agent-project/contracts/look_up_order.json"),
    ),
    (
        "contracts/pay_order.json",
        include_str!("../../../contracts/agent-project/contracts/pay_order.json"),
    ),
];

/// Writes the project into `folder`, which must not be there yet or be
/// empty, and reads it back as `agent check` would.
pub fn write(folder: &Path, image: &str) -> Result<Project, String> {
    if !definition::is_a_session_image(image) {
        return Err(format!(
            "{image} is not a session image's whole name: `sandbox/session-image.sh name` prints it"
        ));
    }
    match fs::read_dir(folder) {
        Ok(mut entries) => {
            // A folder that another account could write to could have a
            // link put in it while the project is written.
            plain_files::is_kept_to_this_account(folder)?;
            if entries.next().is_some() {
                return Err(format!(
                    "{} is not empty; `agent new` writes only into a new or an empty folder",
                    folder.display()
                ));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // The folder, and any folder above it that is made with it, is
            // given its mode here rather than by the umask: some Linux
            // systems give every new folder group write, a umask of 0002,
            // and `agent` refuses a folder that another account can change.
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o755)
                .create(folder)
                .map_err(|error| format!("{} could not be made: {error}", folder.display()))?;
            plain_files::is_kept_to_this_account(folder)?;
        }
        Err(error) => {
            return Err(format!("{} could not be read: {error}", folder.display()));
        }
    }
    let example = example_definition();
    let example_image = Json::parse(example.as_bytes())
        .ok()
        .and_then(|declared| {
            declared
                .as_object()?
                .get("image")?
                .as_str()
                .map(str::to_owned)
        })
        .ok_or("the example built into this program names no image")?;
    plain_files::is_project_folder_kept(folder)?;
    plain_files::private_folder(&folder.join("contracts"))?;
    for (name, text) in FILES {
        let text = if name == "agent.json" {
            text.replace(&example_image, image)
        } else {
            text.to_owned()
        };
        // Made new, so that no link that is there is followed.
        plain_files::write_new(&folder.join(name), text.as_bytes())?;
    }
    let project = Project::read(folder).map_err(|problems| problems.join("; "))?;
    let problems = project.problems();
    if !problems.is_empty() {
        return Err(problems.join("; "));
    }
    Ok(project)
}

fn example_definition() -> &'static str {
    FILES
        .iter()
        .find(|(name, _)| *name == "agent.json")
        .map_or("", |(_, text)| *text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_project_is_written_whole_and_fits_together() -> Result<(), String> {
        let folder = std::env::temp_dir().join(format!("agent-new-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        // The image's name is in the example once, so it is all that changes.
        let example = example_definition();
        assert_eq!(example.matches("localhost/platform-session:").count(), 1);
        let project = write(&folder, "localhost/platform-session:0123456789ab")?;
        assert_eq!(
            project.agent.definition.image,
            "localhost/platform-session:0123456789ab"
        );
        assert!(
            write(&folder, "localhost/platform-session:0123456789ab").is_err(),
            "not empty"
        );
        fs::remove_dir_all(&folder).map_err(|error| error.to_string())?;
        assert!(write(&folder, "platform-session:latest").is_err());
        assert!(
            !folder.exists(),
            "nothing is written for an image that is not one"
        );
        Ok(())
    }
}
