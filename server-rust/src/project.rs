use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use agent_core::{
    RunResolveContext, Workspace, WorkspaceContext, WorkspaceDirectory, WorkspaceResolver,
};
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
    pub accessible_directories: Vec<WorkspaceDirectory>,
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
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub accessible_directories: Vec<WorkspaceDirectory>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UpdateProjectRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub name: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub directory: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub accessible_directories: Option<Vec<WorkspaceDirectory>>,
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
        let accessible_directories =
            self.normalize_accessible_directories(&directory, request.accessible_directories)?;
        let timestamp = now();
        let project = ProductProject {
            id,
            name: request.name,
            directory: directory.to_string_lossy().into_owned(),
            accessible_directories,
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
        let directory_changed = !request.directory.is_empty();
        if directory_changed {
            project.directory = self
                .absolute_directory(&request.directory)
                .to_string_lossy()
                .into_owned();
        }
        if let Some(directories) = request.accessible_directories {
            project.accessible_directories =
                self.normalize_accessible_directories(Path::new(&project.directory), directories)?;
        } else if directory_changed {
            project.accessible_directories = self.normalize_accessible_directories(
                Path::new(&project.directory),
                std::mem::take(&mut project.accessible_directories),
            )?;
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

    pub fn workspace_context(&self, project_id: &str) -> Option<WorkspaceContext> {
        let root = self.resolve_files_root(project_id).ok()?;
        let accessible_directories = self
            .store
            .project(project_id)
            .map(|project| project.accessible_directories)
            .unwrap_or_default();
        Some(WorkspaceContext {
            root,
            accessible_directories,
        })
    }

    fn normalize_accessible_directories(
        &self,
        main_directory: &Path,
        directories: Vec<WorkspaceDirectory>,
    ) -> Result<Vec<WorkspaceDirectory>, ProductError> {
        let mut normalized: Vec<WorkspaceDirectory> = Vec::with_capacity(directories.len());
        for (index, mut directory) in directories.into_iter().enumerate() {
            if directory.path.as_os_str().is_empty() {
                return Err(ProductError::Invalid(format!(
                    "accessible directory {} path required",
                    index + 1
                )));
            }
            let path = self.absolute_directory(&directory.path.to_string_lossy());
            if !path.is_dir() {
                return Err(ProductError::Invalid(format!(
                    "accessible directory is not a readable directory: {}",
                    path.display()
                )));
            }
            let path = std::fs::canonicalize(path)?;
            if paths_overlap(main_directory, &path)
                || normalized
                    .iter()
                    .any(|existing| paths_overlap(&existing.path, &path))
            {
                return Err(ProductError::Invalid(format!(
                    "accessible directories must not overlap the main directory or each other: {}",
                    path.display()
                )));
            }
            if directory.alias.trim().is_empty() {
                directory.alias = path
                    .file_name()
                    .map(|name| sanitize_alias(&name.to_string_lossy()))
                    .unwrap_or_default();
            }
            if directory.alias.is_empty() {
                directory.alias = format!("dir-{}", index + 1);
            }
            directory.alias = directory.alias.trim().to_owned();
            validate_alias(&directory.alias)?;
            if directory.alias.eq_ignore_ascii_case("main")
                || normalized.iter().any(|existing| {
                    existing.alias.eq_ignore_ascii_case(&directory.alias)
                        || (!directory.id.is_empty() && existing.id == directory.id)
                })
            {
                return Err(ProductError::Invalid(format!(
                    "accessible directory alias/id must be unique and not main: {}",
                    directory.alias
                )));
            }
            if directory.id.is_empty() {
                directory.id = new_id("dir");
            }
            directory.path = path;
            directory.alias = directory.alias.trim().to_owned();
            directory.description = directory.description.trim().to_owned();
            normalized.push(directory);
        }
        Ok(normalized)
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

fn sanitize_alias(value: &str) -> String {
    let mut alias = String::new();
    for character in value.chars() {
        if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.') {
            alias.push(character);
        } else if character.is_whitespace() && !alias.ends_with('-') {
            alias.push('-');
        }
    }
    alias.trim_matches(['-', '.']).to_owned()
}

fn validate_alias(alias: &str) -> Result<(), ProductError> {
    let alias = alias.trim();
    if alias.is_empty()
        || alias.len() > 64
        || matches!(alias, "." | "..")
        || !alias.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
        })
    {
        return Err(ProductError::Invalid(format!(
            "invalid accessible directory alias: {alias}; use letters, numbers, dot, dash or underscore"
        )));
    }
    Ok(())
}

fn paths_overlap(left: &Path, right: &Path) -> bool {
    let canonical = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.clean());
    let left = canonical(left);
    let right = canonical(right);
    inside_root(&left, &right) || inside_root(&right, &left)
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
        let context = self.projects.workspace_context(project_id)?;
        Some(Arc::new(WorkWorkspace {
            projects: self.projects.clone(),
            project_id: project_id.to_string(),
            context,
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
        if expanded.starts_with('@') {
            return self
                .projects
                .resolve_file_path(&self.project_id, &expanded, false)
                .map_err(|error| error.to_string());
        }
        if let Ok(resolved) = self
            .projects
            .resolve_file_path(&self.project_id, &expanded, false)
        {
            return Ok(resolved);
        }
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
        let accessible_directories = serde_json::to_string(&project.accessible_directories)
            .map_err(|error| ProductError::Invalid(error.to_string()))?;
        self.conn.lock().expect("product store lock").execute(
            "INSERT INTO product_projects(id, name, directory, accessible_directories, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![project.id, project.name, project.directory, accessible_directories, project.created_at, project.updated_at],
        )?;
        Ok(())
    }

    pub fn project(&self, id: &str) -> Result<ProductProject, ProductError> {
        self.conn
            .lock()
            .expect("product store lock")
            .query_row(
                "SELECT id, name, directory, accessible_directories, created_at, updated_at FROM product_projects WHERE id = ?1",
                [id],
                project_from_row,
            )
            .optional()?
            .ok_or_else(|| ProductError::NotFound(format!("project {id}")))
    }

    pub fn list_projects(&self) -> Result<Vec<ProductProject>, ProductError> {
        let conn = self.conn.lock().expect("product store lock");
        let mut statement = conn.prepare(
            "SELECT id, name, directory, accessible_directories, created_at, updated_at FROM product_projects ORDER BY created_at DESC",
        )?;
        let rows = statement.query_map([], project_from_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn update_project(&self, project: &ProductProject) -> Result<(), ProductError> {
        let accessible_directories = serde_json::to_string(&project.accessible_directories)
            .map_err(|error| ProductError::Invalid(error.to_string()))?;
        self.conn.lock().expect("product store lock").execute(
            "UPDATE product_projects SET name = ?2, directory = ?3, accessible_directories = ?4, updated_at = ?5 WHERE id = ?1",
            params![
                project.id,
                project.name,
                project.directory,
                accessible_directories,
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
    let accessible_directories: String = row.get(3)?;
    Ok(ProductProject {
        id: row.get(0)?,
        name: row.get(1)?,
        directory: row.get(2)?,
        accessible_directories: serde_json::from_str(&accessible_directories).unwrap_or_default(),
        created_at: row.get(4)?,
        updated_at: row.get(5)?,
    })
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_crud_paths_workdirs_and_session_listing_contract() {
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(ProductStore::in_memory().unwrap());
        let manager = ProjectManager::new(store.clone(), temp.path());
        let default = manager
            .create(CreateProjectRequest {
                name: "Default".into(),
                directory: String::new(),
                ..Default::default()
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
                ..Default::default()
            })
            .unwrap();
        assert_eq!(PathBuf::from(&custom.directory), temp.path().join("custom"));
        let updated = manager
            .update(
                &custom.id,
                UpdateProjectRequest {
                    name: "Renamed".into(),
                    directory: "updated".into(),
                    accessible_directories: None,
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
                ..Default::default()
            })
            .is_err());
    }

    #[test]
    fn accessible_directories_persist_and_keep_main_as_default() {
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(ProductStore::in_memory().unwrap());
        let manager = ProjectManager::new(store, temp.path());
        let docs = temp.path().join("shared-docs");
        let sdk = temp.path().join("shared-sdk");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::create_dir_all(&sdk).unwrap();
        let project = manager
            .create(CreateProjectRequest {
                name: "Multi-root".into(),
                directory: "main".into(),
                accessible_directories: vec![
                    WorkspaceDirectory {
                        alias: "docs".into(),
                        path: docs.clone(),
                        description: "Reports".into(),
                        access: agent_core::WorkspaceAccess::ReadWrite,
                        ..Default::default()
                    },
                    WorkspaceDirectory {
                        alias: "sdk".into(),
                        path: sdk.clone(),
                        access: agent_core::WorkspaceAccess::ReadOnly,
                        ..Default::default()
                    },
                ],
            })
            .unwrap();
        assert_eq!(project.accessible_directories.len(), 2);
        assert!(!project.accessible_directories[0].id.is_empty());

        let reloaded = manager.get(&project.id).unwrap();
        assert_eq!(
            reloaded.accessible_directories,
            project.accessible_directories
        );
        let context = manager.workspace_context(&project.id).unwrap();
        assert_eq!(context.root, temp.path().join("main"));
        assert_eq!(context.accessible_directories[1].alias, "sdk");

        let renamed = manager
            .update(
                &project.id,
                UpdateProjectRequest {
                    name: "Renamed".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(renamed.accessible_directories.len(), 2);
        let cleared = manager
            .update(
                &project.id,
                UpdateProjectRequest {
                    accessible_directories: Some(vec![]),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(cleared.accessible_directories.is_empty());
    }
    #[test]
    fn accessible_directory_validation_rejects_overlap_and_duplicate_alias() {
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(ProductStore::in_memory().unwrap());
        let manager = ProjectManager::new(store, temp.path());
        let docs = temp.path().join("docs");
        let sdk = temp.path().join("sdk");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::create_dir_all(&sdk).unwrap();
        let error = manager
            .create(CreateProjectRequest {
                name: "Duplicate aliases".into(),
                directory: "main".into(),
                accessible_directories: vec![
                    WorkspaceDirectory {
                        alias: "docs".into(),
                        path: docs.clone(),
                        ..Default::default()
                    },
                    WorkspaceDirectory {
                        alias: " docs ".into(),
                        path: sdk.clone(),
                        ..Default::default()
                    },
                ],
            })
            .unwrap_err();
        assert!(error.to_string().contains("unique"));
        let error = manager
            .create(CreateProjectRequest {
                name: "Overlap".into(),
                directory: "overlap-main".into(),
                accessible_directories: vec![WorkspaceDirectory {
                    alias: "nested".into(),
                    path: temp.path().join("overlap-main"),
                    ..Default::default()
                }],
            })
            .unwrap_err();
        assert!(error.to_string().contains("must not overlap"));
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
