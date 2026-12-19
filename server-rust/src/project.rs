use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use agent_core::{RunResolveContext, Workspace, WorkspaceContext, WorkspaceResolver};
use path_clean::PathClean;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::product::{new_id, now, ProductError, ProductSession, ProductStore};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProductProject {
    pub id: String,
    pub name: String,
    pub directory: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CreateProjectRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub name: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub directory: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UpdateProjectRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub name: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub directory: String,
}

#[derive(Clone)]
pub struct ProjectManager {
    pub(crate) store: Arc<ProductStore>,
    pub(crate) data_dir: Arc<PathBuf>,
}
impl ProjectManager {
    pub fn new(store: Arc<ProductStore>, data_dir: impl Into<PathBuf>) -> Self {
        Self {
            store,
            data_dir: Arc::new(data_dir.into()),
        }
    }

    pub fn project_dir(&self, project_id: &str) -> PathBuf {
        self.data_dir.join(project_id)
    }

    pub fn create(&self, request: CreateProjectRequest) -> Result<ProductProject, ProductError> {
        if request.name.is_empty() {
            return Err(ProductError::Invalid("name required".into()));
        }
        let id = new_id("proj");
        let directory = if request.directory.is_empty() {
            self.project_dir(&id).join("files")
        } else {
            self.absolute_directory(&request.directory)
        };
        std::fs::create_dir_all(&directory)?;
        let timestamp = now();
        let project = ProductProject {
            id,
            name: request.name,
            directory: directory.to_string_lossy().into_owned(),
            created_at: timestamp.clone(),
            updated_at: timestamp,
        };
        self.store.create_project(&project)?;
        Ok(project)
    }

    pub fn get(&self, id: &str) -> Result<ProductProject, ProductError> {
        self.store.project(id)
    }

    pub fn list(&self) -> Result<Vec<ProductProject>, ProductError> {
        self.store.list_projects()
    }

    pub fn update(
        &self,
        id: &str,
        request: UpdateProjectRequest,
    ) -> Result<ProductProject, ProductError> {
        let mut project = self.store.project(id)?;
        if !request.name.is_empty() {
            project.name = request.name;
        }
        if !request.directory.is_empty() {
            project.directory = self
                .absolute_directory(&request.directory)
                .to_string_lossy()
                .into_owned();
        }
        project.updated_at = now();
        self.store.update_project(&project)?;
        Ok(project)
    }

    pub fn delete(&self, id: &str) -> Result<(), ProductError> {
        self.store.delete_project(id)
    }

    pub fn sessions(&self, project_id: &str) -> Result<Vec<ProductSession>, ProductError> {
        self.store.list_project_sessions(project_id)
    }

    pub fn resolve_work_dir(&self, project_id: &str) -> PathBuf {
        if project_id.is_empty() {
            return (*self.data_dir).clone();
        }
        match self.store.project(project_id) {
            Ok(project) if !project.directory.is_empty() => PathBuf::from(project.directory),
            Ok(_) => {
                let directory = self.project_dir(project_id).join("files");
                if let Err(error) = std::fs::create_dir_all(&directory) {
                    tracing::warn!(%error, %project_id, "default project directory creation failed");
                }
                directory
            }
            Err(_) => (*self.data_dir).clone(),
        }
    }

    fn absolute_directory(&self, directory: &str) -> PathBuf {
        let path = Path::new(directory);
        if path.is_absolute() {
            path.clean()
        } else {
            self.data_dir.join(path).clean()
        }
    }
}

/// Host implementation of the Agent workspace boundary backed by ProjectManager.
#[derive(Clone)]
pub struct WorkWorkspaceResolver {
    projects: ProjectManager,
}
impl WorkWorkspaceResolver {
    pub fn new(projects: ProjectManager) -> Self {
        Self { projects }
    }

    pub fn workspace_for_project(&self, project_id: &str) -> Option<Arc<dyn Workspace>> {
        let root = self.projects.resolve_files_root(project_id).ok()?;
        Some(Arc::new(WorkWorkspace {
            projects: self.projects.clone(),
            project_id: project_id.to_string(),
            context: WorkspaceContext { root },
        }))
    }
}
impl WorkspaceResolver for WorkWorkspaceResolver {
    fn resolve(&self, context: &RunResolveContext) -> Option<Arc<dyn Workspace>> {
        self.workspace_for_project(&context.project_id)
    }
}

struct WorkWorkspace {
    projects: ProjectManager,
    project_id: String,
    context: WorkspaceContext,
}
impl Workspace for WorkWorkspace {
    fn context(&self) -> &WorkspaceContext {
        &self.context
    }
    fn resolve_path(&self, path: &str, mutable: bool) -> Result<PathBuf, String> {
        let expanded = expand_work_home_refs(path);
        self.projects
            .resolve_file_path(&self.project_id, &expanded, mutable)
            .map_err(|error| error.to_string())
    }
    fn resolve_read_path(&self, path: &str) -> Result<PathBuf, String> {
        let expanded = expand_work_home_refs(path);
        let home = crate::product_config::default_work_home();
        let plugins = home.join("plugins");
        resolve_read_path_with_plugins(&self.context.root, &plugins, path, &expanded)
    }
}

fn resolve_read_path_with_plugins(
    project_root: &Path,
    plugins_root: &Path,
    original: &str,
    expanded: &str,
) -> Result<PathBuf, String> {
    let target = Path::new(expanded);
    let resolved = if target.is_absolute() {
        target.clean()
    } else {
        project_root.join(target).clean()
    };
    if inside_root(&project_root.clean(), &resolved)
        || inside_root(&plugins_root.clean(), &resolved)
    {
        return Ok(resolved);
    }
    Err(format!(
        "path {original:?} is outside project directory (and not under $WORK_HOME/plugins). Use project-relative paths, or use an absolute path under $WORK_HOME/plugins for plugin scripts"
    ))
}

fn expand_work_home_refs(path: &str) -> String {
    let home = crate::product_config::default_work_home();
    let home = home.to_string_lossy();
    if path == "$WORK_HOME" || path == "${WORK_HOME}" {
        return home.into_owned();
    }
    for prefix in ["$WORK_HOME/", "${WORK_HOME}/"] {
        if let Some(rest) = path.strip_prefix(prefix) {
            return Path::new(home.as_ref())
                .join(rest)
                .to_string_lossy()
                .into_owned();
        }
    }
    path.to_string()
}

fn inside_root(root: &Path, target: &Path) -> bool {
    target == root || target.starts_with(root)
}

impl ProductStore {
    pub fn create_project(&self, project: &ProductProject) -> Result<(), ProductError> {
        self.conn.lock().expect("product store lock").execute(
            "INSERT INTO product_projects(id, name, directory, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![project.id, project.name, project.directory, project.created_at, project.updated_at],
        )?;
        Ok(())
    }

    pub fn project(&self, id: &str) -> Result<ProductProject, ProductError> {
        self.conn
            .lock()
            .expect("product store lock")
            .query_row(
                "SELECT id, name, directory, created_at, updated_at FROM product_projects WHERE id = ?1",
                [id],
                project_from_row,
            )
            .optional()?
            .ok_or_else(|| ProductError::NotFound(format!("project {id}")))
    }

    pub fn list_projects(&self) -> Result<Vec<ProductProject>, ProductError> {
        let conn = self.conn.lock().expect("product store lock");
        let mut statement = conn.prepare(
            "SELECT id, name, directory, created_at, updated_at FROM product_projects ORDER BY created_at DESC",
        )?;
        let rows = statement.query_map([], project_from_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn update_project(&self, project: &ProductProject) -> Result<(), ProductError> {
        self.conn.lock().expect("product store lock").execute(
            "UPDATE product_projects SET name = ?2, directory = ?3, updated_at = ?4 WHERE id = ?1",
            params![
                project.id,
                project.name,
                project.directory,
                project.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn delete_project(&self, id: &str) -> Result<(), ProductError> {
        self.conn
            .lock()
            .expect("product store lock")
            .execute("DELETE FROM product_projects WHERE id = ?1", [id])?;
        Ok(())
    }
}

fn project_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ProductProject> {
    Ok(ProductProject {
        id: row.get(0)?,
        name: row.get(1)?,
        directory: row.get(2)?,
        created_at: row.get(3)?,
        updated_at: row.get(4)?,
    })
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_crud_paths_workdirs_and_session_listing_match_go_contract() {
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(ProductStore::in_memory().unwrap());
        let manager = ProjectManager::new(store.clone(), temp.path());
        let default = manager
            .create(CreateProjectRequest {
                name: "Default".into(),
                directory: String::new(),
            })
            .unwrap();
        assert_eq!(
            PathBuf::from(&default.directory),
            temp.path().join(&default.id).join("files")
        );
        assert!(PathBuf::from(&default.directory).is_dir());
        let custom = manager
            .create(CreateProjectRequest {
                name: "Custom".into(),
                directory: "workspace/../custom".into(),
            })
            .unwrap();
        assert_eq!(PathBuf::from(&custom.directory), temp.path().join("custom"));
        let updated = manager
            .update(
                &custom.id,
                UpdateProjectRequest {
                    name: "Renamed".into(),
                    directory: "updated".into(),
                },
            )
            .unwrap();
        assert_eq!(updated.name, "Renamed");
        assert_eq!(
            PathBuf::from(&updated.directory),
            temp.path().join("updated")
        );
        assert_eq!(
            manager.resolve_work_dir(&updated.id),
            temp.path().join("updated")
        );
        assert_eq!(manager.resolve_work_dir(""), temp.path());
        assert_eq!(manager.list().unwrap().len(), 2);
        store
            .create_session(&ProductSession {
                id: "session-project".into(),
                project_id: custom.id.clone(),
                status: "active".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(manager.sessions(&custom.id).unwrap().len(), 1);
        manager.delete(&custom.id).unwrap();
        assert!(manager.get(&custom.id).is_err());
        assert_eq!(manager.sessions(&custom.id).unwrap().len(), 1);
        assert!(manager
            .create(CreateProjectRequest {
                name: String::new(),
                directory: String::new(),
            })
            .is_err());
    }

    #[test]
    fn read_paths_allow_plugins_tree_but_reject_other_outside_paths() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        let plugins = temp.path().join("home").join("plugins");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&plugins).unwrap();
        let relative =
            resolve_read_path_with_plugins(&project, &plugins, "src/main.rs", "src/main.rs")
                .unwrap();
        assert_eq!(relative, project.join("src/main.rs"));
        let plugin_file = plugins.join("pack").join("run.sh");
        let absolute = plugin_file.to_string_lossy().into_owned();
        let resolved =
            resolve_read_path_with_plugins(&project, &plugins, &absolute, &absolute).unwrap();
        assert_eq!(resolved, plugin_file);
        let outside = temp.path().join("secret.txt");
        let outside_str = outside.to_string_lossy().into_owned();
        let error = resolve_read_path_with_plugins(&project, &plugins, &outside_str, &outside_str)
            .unwrap_err();
        assert!(error.contains("$WORK_HOME/plugins"));
        assert!(resolve_read_path_with_plugins(
            &project,
            &plugins,
            "../secret.txt",
            "../secret.txt"
        )
        .is_err());
    }
}
