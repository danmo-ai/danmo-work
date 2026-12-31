use danmo_work_server::{composition::CompositionConfig, serve, AppState};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if danmo_work_server::sandbox::maybe_reexec() {
        return Ok(());
    }
    init_tracing();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async_main())
}

fn init_tracing() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .try_init();
}

async fn async_main() -> Result<(), Box<dyn std::error::Error>> {
    let listen = std::env::var("WORK_REST_LISTEN")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            std::env::var("WORK_ADDR")
                .ok()
                .filter(|value| !value.trim().is_empty())
        })
        .unwrap_or_else(|| "127.0.0.1:7802".into())
        .parse()?;
    let config = CompositionConfig::from_env();
    if let Err(error) = danmo_work_server::builtin_resources::sync_builtin_to_fs(&config.data_dir) {
        tracing::warn!(%error, "builtin resource sync failed");
    }
    if let Err(error) = danmo_work_server::builtin_resources::sync_builtin_plugins(&config.data_dir)
    {
        tracing::warn!(%error, "builtin plugin sync failed");
    }
    if std::env::var("WORK_RUN_STARTUP_MIGRATION").ok().as_deref() == Some("1") {
        let history_db = config
            .work_db_path
            .parent()
            .unwrap_or(&config.data_dir)
            .join("history.db");
        let history_db = if history_db.exists() {
            history_db
        } else {
            config.work_db_path.clone()
        };
        let report =
            danmo_work_server::migration::migrate(&danmo_work_server::migration::MigrationPaths {
                work_db: config.work_db_path.clone(),
                history_db,
                product_db: config.product_db_path.clone(),
                agent_db: config.runtime_path(),
                backup_dir: config.data_dir.join("migration-backups"),
            })?;
        tracing::info!(?report, "one-time legacy database migration completed");
    }
    let secret_store = std::sync::Arc::new(danmo_work_server::secrets::WorkSecretStore::new(
        &config.work_db_path,
    ));
    match secret_store.initialize() {
        Ok(status) => {
            if status.fallback {
                tracing::warn!(
                    backend = %status.backend,
                    "provider secrets are using the local-file fallback"
                );
            } else {
                tracing::info!(backend = %status.backend, "provider secret storage initialized");
            }
        }
        Err(error) => tracing::warn!(%error, "provider secret storage initialization failed"),
    }
    let composition = danmo_work_server::composition::build_embedded_composition_with_store(
        &config,
        (*secret_store).clone(),
    )?;
    let agent = composition.agent.clone();
    let tables = std::sync::Arc::new(danmo_work_server::table_store::TableStore::open(
        config.store_db_path.clone(),
    )?);
    danmo_work_server::table_store::register_table_tools(&agent, tables.clone())?;
    danmo_work_server::plan::register_plan_tools(&agent)?;
    danmo_work_server::plan::register_todo_tool(&agent)?;
    let product_store = std::sync::Arc::new(danmo_work_server::product::ProductStore::open(
        config.product_db_path.clone(),
    )?);
    let agents = danmo_work_server::agents::AgentManager::new(config.data_dir.clone());
    let knowledge_dir = config
        .product_db_path
        .parent()
        .unwrap_or(&config.data_dir)
        .join("knowledge");
    let knowledge = danmo_work_server::knowledge::KnowledgeManager::open(
        config.product_db_path.clone(),
        knowledge_dir,
        danmo_work_server::knowledge::KnowledgeConfig::default(),
    )?;
    let skills = danmo_work_server::skill_library::SkillManager::new(config.data_dir.clone());
    let plugins = danmo_work_server::plugins::PluginManager::new(config.data_dir.clone());
    plugins.init_components(&skills, &agents, &knowledge);
    if knowledge.get_base("kb-office-ir").is_ok() {
        if let Err(error) = knowledge.delete_base("kb-office-ir") {
            tracing::warn!(%error, "retired plugin knowledge base cleanup failed");
        }
    }
    let plugin_hooks = plugins.hooks();
    let mcp =
        danmo_work_server::mcp::McpManager::open(&config.data_dir, Some(secret_store.clone()))?
            .with_catalog(agent.tool_catalog());
    mcp.set_plugin_mcp_files(plugins.mcp_files());
    let config_path = std::env::var("WORK_CONFIG")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            danmo_work_server::product_config::default_work_home().join("config.yaml")
        });
    let config_manager = danmo_work_server::product_config::ConfigManager::open(&config_path)?;
    let sandbox_runtime = danmo_work_server::sandbox::SandboxRuntime::new(config_manager.clone());
    mcp.set_sandbox_runtime(sandbox_runtime.clone());
    let computer_manager = danmo_work_server::computer::ComputerManager::new(
        config_manager.clone(),
        Some(sandbox_runtime.clone()),
    );
    let browser_manager = danmo_work_server::browser::BrowserManager::new(
        config_manager.clone(),
        Some(sandbox_runtime.clone()),
    );
    let remote_connector = {
        let cfg = config_manager.get_config()?;
        danmo_work_server::remote::connector_from_config(
            &cfg,
            &danmo_work_server::env_tar::app_version(),
            &danmo_work_server::product_config::default_work_home()
                .join("remote.json")
                .to_string_lossy(),
        )
        .map_err(std::io::Error::other)?
    };
    agent.set_run_config(danmo_work_server::runtime_config::run_config_from_manager(
        &config_manager,
    ));
    let market = danmo_work_server::market::MarketManager::new(
        config_manager.clone(),
        skills.clone(),
        mcp.clone(),
        plugins.clone(),
    );
    agent.set_approval_factory(std::sync::Arc::new(
        danmo_work_server::approvals::ProductApprovalFactory::new(product_store.clone())
            .with_agent(&agent),
    ));
    let projects = danmo_work_server::project::ProjectManager::new(
        product_store.clone(),
        config.data_dir.clone(),
    );
    if projects
        .list()
        .map(|items| items.is_empty())
        .unwrap_or(false)
    {
        if let Err(error) = projects.create(danmo_work_server::project::CreateProjectRequest {
            name: "默认项目".into(),
            directory: String::new(),
            ..Default::default()
        }) {
            tracing::warn!(%error, "default project creation failed");
        }
    }
    agent.set_workspace_resolver(std::sync::Arc::new(
        danmo_work_server::project::WorkWorkspaceResolver::new(projects.clone()),
    ));
    let ai_review = danmo_work_server::ai_review::AIReviewManager::new(projects.clone());
    let git = danmo_work_server::git::GitManager::new(
        projects.clone(),
        secret_store.clone(),
        danmo_work_server::product_config::default_work_home().join("git-cred"),
    );
    sandbox_runtime.set_git_credential_dir(git.credential_dir().to_string_lossy().into_owned());
    danmo_work_server::files::register_file_tools(&agent)?;
    danmo_work_server::web_tools::register_web_tools_with_browser(
        &agent,
        config_manager.clone(),
        sandbox_runtime.clone(),
        Some(browser_manager.clone()),
    )?;
    danmo_work_server::browser::register_browser_tools(
        &agent,
        sandbox_runtime.clone(),
        browser_manager.clone(),
    )?;
    danmo_work_server::computer::register_computer_tool(&agent, computer_manager.clone())?;
    danmo_work_server::recall::register_recall_tool(&agent)?;
    danmo_work_server::office::register_office_tools(&agent, projects.clone())?;
    danmo_work_server::terminal::register_exec_shell_tool_with_sandbox(
        &agent,
        Some(sandbox_runtime.clone()),
    )?;
    danmo_work_server::asks::register_ask_user_tool(&agent, product_store.clone())?;
    danmo_work_server::memory::register_memory_tools_with_config(
        &agent,
        product_store.clone(),
        Some(config_manager.clone()),
    )?;
    danmo_work_server::knowledge::register_knowledge_tools(
        &agent,
        knowledge.clone(),
        agents.clone(),
    )?;
    let tool_grants: Vec<String> = danmo_work_server::table_store::table_tool_ids()
        .into_iter()
        .chain(danmo_work_server::plan::plan_tool_ids())
        .chain([danmo_work_server::plan::todo_tool_id()])
        .chain(danmo_work_server::files::file_tool_ids())
        .chain(danmo_work_server::web_tools::web_tool_ids())
        .chain(danmo_work_server::browser::browser_tool_ids())
        .chain(danmo_work_server::computer::computer_tool_ids())
        .chain(danmo_work_server::office::office_tool_ids())
        .chain([danmo_work_server::terminal::exec_shell_tool_id()])
        .chain([danmo_work_server::asks::ask_user_tool_id()])
        .chain(danmo_work_server::memory::memory_tool_ids())
        .chain(danmo_work_server::knowledge::knowledge_tool_ids())
        .chain([
            danmo_work_server::recall::recall_tool_result_tool_id(),
            "recall_history".into(),
        ])
        .chain([danmo_work_server::delegation::delegate_agent_tool_id()])
        .collect();
    danmo_work_server::delegation::register_delegate_agent_tool_with_config(
        &agent,
        product_store.clone(),
        agents.clone(),
        tool_grants.clone(),
        Some(knowledge.clone()),
        Some(mcp.clone()),
        plugin_hooks.clone(),
        Some(config_manager.clone()),
    )?;
    let products = danmo_work_server::product::ProductManager::new(product_store, agent.clone())
        .with_projects(projects.clone())
        .with_agents(agents.clone())
        .with_knowledge(knowledge.clone())
        .with_compaction(
            danmo_work_server::runtime_config::session_compaction_config_from_manager(
                &config_manager,
            ),
        )
        .with_mcp(mcp.clone())
        .with_ai_review(ai_review.clone())
        .with_plugin_hooks(plugin_hooks)
        .with_config_manager(config_manager.clone())
        .with_tool_grants(tool_grants);
    let automations =
        danmo_work_server::automations::AutomationManager::open(config.product_db_path.clone())?;
    automations.set_products(products.clone());
    automations.set_projects(projects.clone());
    automations.set_config(config_manager.clone());
    products.recover_session_deletions()?;
    products.migrate_archived_sessions()?;
    // Waiting gates survive restarts. Only deadlines or explicit decisions wake them.
    let recovered = agent.recover_running().await?;
    tracing::info!(recovered, "embedded agent recovery completed");
    agent.start_scheduler();
    let replayed = products.recover_running()?;
    products.start_compaction_scheduler();
    automations.start_scheduler();
    tracing::info!(replayed, "product projection replay started");
    let discover_mcp = mcp.clone();
    tokio::spawn(async move { discover_mcp.auto_discover_all().await });
    let channel_runtime =
        std::sync::Arc::new(danmo_work_server::channels_runtime::ChannelRuntime::new());
    let catalog = composition.catalog.clone();
    tokio::spawn(async move {
        if let Err(error) = catalog.update_metadata(false).await {
            tracing::warn!(%error, "background models.dev catalog update failed");
        }
    });
    let state = AppState::local(composition.catalog, composition.settings)
        .with_embedded_agent(agent)
        .with_model_secret_store(secret_store.clone())
        .with_product_manager(products)
        .with_project_manager(projects)
        .with_agent_manager(agents)
        .with_knowledge(knowledge)
        .with_skills(skills)
        .with_automations(automations)
        .with_plugins(plugins)
        .with_table_store(tables)
        .with_mcp_manager(mcp)
        .with_config_manager(config_manager)
        .with_git_manager(git)
        .with_ai_review(ai_review)
        .with_market_manager(market)
        .with_sandbox_runtime(sandbox_runtime)
        .with_browser(browser_manager)
        .with_computer(computer_manager)
        .with_remote_connector(remote_connector.clone())
        .with_channel_runtime(channel_runtime.clone());
    remote_connector.start().await;
    channel_runtime.sync_configured(&state).await;
    tracing::info!(%listen, "danmo-work Rust REST listening");
    serve(state, listen).await
}
