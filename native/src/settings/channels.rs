//! Settings channel forms and their live bridge workflows.

use std::{
    collections::{HashMap, HashSet},
    sync::mpsc::{self, Receiver, Sender},
    time::{Duration, Instant},
};

use base64::Engine;
use danmo_ui::{
    egui::{self, RichText},
    prelude::*,
    widgets::Spinner,
};
use serde_json::{json, Value};

use crate::{
    api::{AgentDto, ModelDto, ProjectDto},
    modules::{self, ModuleCtx},
    t,
};

#[derive(Debug)]
enum Event {
    Status {
        channel: String,
        generation: u64,
        result: Result<Value, String>,
    },
    Saved {
        channel: String,
        generation: u64,
        result: Result<Value, String>,
    },
    LoginStarted {
        attempt: u64,
        result: Result<Value, String>,
    },
    LoginWait {
        attempt: u64,
        result: Result<Value, String>,
    },
    PairCode {
        generation: u64,
        result: Result<Value, String>,
    },
    ChannelTest {
        channel: String,
        generation: u64,
        result: Result<Value, String>,
    },
    ChannelPairCode {
        generation: u64,
        result: Result<Value, String>,
    },
}

#[derive(Clone, Default)]
struct WeixinLogin {
    project_id: String,
    session_key: String,
    qrcode_url: String,
    qrcode: Option<egui::TextureHandle>,
    verify_code: String,
    needs_verify: bool,
    waiting: bool,
    message: String,
}

pub struct ChannelCatalog<'a> {
    pub agents: &'a [AgentDto],
    pub models: &'a [ModelDto],
    pub projects: &'a [ProjectDto],
}

pub struct ChannelsModule {
    forms: HashMap<String, Value>,
    status: HashMap<String, Value>,
    errors: HashMap<String, String>,
    loading: HashSet<String>,
    busy: HashSet<String>,
    generation: u64,
    login_attempt: u64,
    login: Option<WeixinLogin>,
    logout_account: Option<String>,
    pair_code: String,
    pair_expires: Option<i64>,
    pair_uri: String,
    pair_qr: Option<egui::TextureHandle>,
    pair_deadline: Option<Instant>,
    test_results: HashMap<String, Value>,
    channel_pair_code: String,
    channel_pair_project: String,
    channel_pair_error: String,
    revoke_open: bool,
    last_hub_poll: Option<Instant>,
    tx: Sender<Event>,
    rx: Receiver<Event>,
}

impl Default for ChannelsModule {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            forms: HashMap::new(),
            status: HashMap::new(),
            errors: HashMap::new(),
            loading: HashSet::new(),
            busy: HashSet::new(),
            generation: 0,
            login_attempt: 0,
            login: None,
            logout_account: None,
            pair_code: String::new(),
            pair_expires: None,
            pair_uri: String::new(),
            pair_qr: None,
            pair_deadline: None,
            test_results: HashMap::new(),
            channel_pair_code: String::new(),
            channel_pair_project: String::new(),
            channel_pair_error: String::new(),
            revoke_open: false,
            last_hub_poll: None,
            tx,
            rx,
        }
    }
}

impl ChannelsModule {
    pub fn reset(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.login_attempt = self.login_attempt.wrapping_add(1);
        self.forms.clear();
        self.status.clear();
        self.errors.clear();
        self.loading.clear();
        self.busy.clear();
        self.login = None;
        self.logout_account = None;
        self.pair_code.clear();
        self.pair_expires = None;
        self.pair_uri.clear();
        self.pair_qr = None;
        self.pair_deadline = None;
        self.test_results.clear();
        self.channel_pair_code.clear();
        self.channel_pair_project.clear();
        self.channel_pair_error.clear();
        self.revoke_open = false;
        self.last_hub_poll = None;
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        module: &mut ModuleCtx<'_>,
        channel: &str,
        title: &str,
        catalog: &ChannelCatalog<'_>,
    ) {
        self.drain(module);
        self.load(channel, module);
        if channel == "hub"
            && self
                .status
                .get(channel)
                .is_some_and(|status| boolean(status, "enabled", false))
            && self
                .last_hub_poll
                .is_some_and(|at| at.elapsed() >= Duration::from_secs(3))
        {
            self.status.remove(channel);
            self.load(channel, module);
        }
        let busy = self.busy.contains(channel);
        let mut save =
            ui.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::S));
        let label = if channel == "hub" { "Hub" } else { title };
        modules::pane_title_action(ui, module.theme, label, |ui| {
            if Button::primary(t!("保存"))
                .enabled(!busy && self.forms.contains_key(channel))
                .loading(busy)
                .show(ui)
                .clicked()
            {
                save = true;
            }
        });
        if let Some(error) = self.errors.get(channel).cloned() {
            let mut retry = false;
            Notice::danger(t!("渠道操作失败"))
                .body(error.as_str())
                .show(ui);
            ui.add_space(6.0);
            if Button::new(t!("重新读取状态"))
                .size(ControlSize::Small)
                .show(ui)
                .clicked()
            {
                retry = true;
            }
            ui.add_space(12.0);
            if retry {
                self.status.remove(channel);
                self.load(channel, module);
            }
        }
        if self.loading.contains(channel) && !self.status.contains_key(channel) {
            modules::loading_block(ui);
            return;
        }
        if !self.forms.contains_key(channel) {
            if let Some(status) = self.status.get(channel) {
                self.forms.insert(
                    channel.to_owned(),
                    initial_form(
                        channel,
                        status,
                        catalog.agents,
                        catalog.models,
                        catalog.projects,
                    ),
                );
            }
        }
        if !self.forms.contains_key(channel) {
            modules::loading_block(ui);
            return;
        }
        let mut form = self.forms.get(channel).cloned().unwrap_or_default();
        match channel {
            "hub" => self.hub_form(ui, module, &mut form),
            _ => {
                self.status_card(ui, module.theme, channel);
                ui.add_space(12.0);
                routing_form(
                    ui,
                    module.theme,
                    channel,
                    &mut form,
                    catalog.agents,
                    catalog.models,
                    catalog.projects,
                );
                ui.add_space(12.0);
                match channel {
                    "feishu" => feishu_form(ui, module.theme, &mut form),
                    "wecom" => wecom_form(ui, module.theme, &mut form),
                    "qq" => qq_form(ui, module.theme, &mut form),
                    "weixin" => self.weixin_accounts(ui, module, &form, catalog.projects),
                    _ => {}
                }
                ui.add_space(12.0);
                self.connection_pair_section(ui, module, channel, &form);
            }
        }
        self.forms.insert(channel.to_owned(), form);
        if save {
            self.save(channel, module);
        }
        if channel == "weixin" {
            self.weixin_login_dialog(module, catalog.projects);
            self.weixin_logout_dialog(module);
        }
        if channel == "hub" {
            self.hub_revoke_dialog(module);
        }
    }

    fn load(&mut self, channel: &str, module: &ModuleCtx<'_>) {
        if self.loading.contains(channel) {
            return;
        }
        if !module.network {
            if !self.status.contains_key(channel) {
                self.status
                    .insert(channel.to_owned(), demo_status(channel, module));
            }
            return;
        }
        if self.status.contains_key(channel) {
            return;
        }
        self.loading.insert(channel.to_owned());
        self.errors.remove(channel);
        let api = module.api.clone();
        let path = status_path(channel);
        let generation = self.generation;
        let channel = channel.to_owned();
        if channel == "hub" {
            self.last_hub_poll = Some(Instant::now());
        }
        spawn(&self.tx, module.ctx, move || {
            let result = api.get_json(&path);
            Event::Status {
                channel,
                generation,
                result,
            }
        });
    }

    fn reload(&mut self, channel: &str, module: &ModuleCtx<'_>) {
        self.status.remove(channel);
        self.load(channel, module);
    }

    fn save(&mut self, channel: &str, module: &mut ModuleCtx<'_>) {
        if self.busy.contains(channel) {
            return;
        }
        let Some(form) = self.forms.get(channel).cloned() else {
            return;
        };
        if let Some(error) = validate(channel, &form) {
            self.errors.insert(channel.to_owned(), error);
            return;
        }
        let mut body = form.clone();
        if channel != "hub" {
            let users = text(&form, "allowedUsers", "")
                .split([',', '\n'])
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>();
            body["allowedUsers"] = json!(users);
        }
        if channel == "qq" {
            let deny = text(&form, "groupDenyTools", "")
                .split([',', '\n'])
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>();
            body["groupDenyTools"] = json!(deny);
        }
        if channel == "hub" && text(&form, "localBase", "").is_empty() {
            body["localBase"] = json!("http://127.0.0.1:7801");
        }
        self.errors.remove(channel);
        if !module.network {
            self.status.insert(channel.to_owned(), body.clone());
            self.forms.insert(channel.to_owned(), body);
            module
                .toasts
                .success(module.ctx, t!("渠道配置已保存（演示数据）"));
            return;
        }
        self.busy.insert(channel.to_owned());
        let api = module.api.clone();
        let path = save_path(channel);
        let generation = self.generation;
        let channel = channel.to_owned();
        spawn(&self.tx, module.ctx, move || {
            let result = api.put_value(&path, body);
            Event::Saved {
                channel,
                generation,
                result,
            }
        });
    }

    fn drain(&mut self, module: &mut ModuleCtx<'_>) {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                Event::Status {
                    channel,
                    generation,
                    result,
                } if generation == self.generation => {
                    self.loading.remove(&channel);
                    match result {
                        Ok(value) => {
                            self.status.insert(channel.clone(), value.clone());
                            self.forms.entry(channel).or_insert(value);
                        }
                        Err(error) => {
                            self.errors.insert(channel, error);
                        }
                    }
                }
                Event::Saved {
                    channel,
                    generation,
                    result,
                } if generation == self.generation => {
                    self.busy.remove(&channel);
                    self.busy.remove("weixin-account");
                    match result {
                        Ok(value) => {
                            self.status.insert(channel.clone(), value.clone());
                            self.forms.insert(channel.clone(), value);
                            self.errors.remove(&channel);
                            module.toasts.success(module.ctx, t!("渠道配置已保存"));
                        }
                        Err(error) => {
                            // The bridge can fail after config persistence. Always reread.
                            self.errors.insert(channel.clone(), error);
                            self.reload(&channel, module);
                        }
                    }
                }
                Event::LoginStarted { attempt, result } if attempt == self.login_attempt => {
                    self.busy.remove("weixin-login");
                    let Some(login) = self.login.as_mut() else {
                        continue;
                    };
                    match result {
                        Ok(value) => {
                            login.session_key = string(&value, "sessionKey");
                            login.qrcode_url = string(&value, "qrcodeUrl");
                            login.message = string(&value, "message");
                            if let Some(image) = decode_data_image(&login.qrcode_url, module.ctx) {
                                login.qrcode = Some(image);
                            }
                            self.wait_login(module, false);
                        }
                        Err(error) => login.message = error,
                    }
                }
                Event::LoginWait { attempt, result } if attempt == self.login_attempt => {
                    self.busy.remove("weixin-login");
                    let Some(login) = self.login.as_mut() else {
                        continue;
                    };
                    login.waiting = false;
                    let mut refreshed_qr = false;
                    match result {
                        Ok(value) => {
                            login.message = string(&value, "message");
                            let qrcode_url = string(&value, "qrcodeUrl");
                            if !qrcode_url.is_empty() {
                                login.qrcode_url = qrcode_url.clone();
                                if let Some(image) = decode_data_image(&qrcode_url, module.ctx) {
                                    login.qrcode = Some(image);
                                }
                                refreshed_qr = true;
                            }
                            if boolean(&value, "needsVerifyCode", false) {
                                login.needs_verify = true;
                            } else if boolean(&value, "connected", false)
                                || boolean(&value, "alreadyConnected", false)
                            {
                                self.login = None;
                                module.toasts.success(module.ctx, t!("微信账号已连接"));
                                self.reload("weixin", module);
                            } else if login.message.is_empty() {
                                login.message = t!("扫码尚未完成，请重试。").to_owned();
                            }
                        }
                        Err(error) => login.message = error,
                    }
                    if refreshed_qr && self.login.is_some() {
                        self.wait_login(module, false);
                    }
                }
                Event::ChannelTest {
                    channel,
                    generation,
                    result,
                } if generation == self.generation => {
                    self.busy.remove(&format!("test-{channel}"));
                    let value = match result {
                        Ok(value) => value,
                        Err(error) => json!({
                            "ok": false,
                            "steps": [{"name": "请求", "ok": false, "detail": error}],
                        }),
                    };
                    self.test_results.insert(channel, value);
                }
                Event::ChannelPairCode { generation, result } if generation == self.generation => {
                    self.busy.remove("channel-pair");
                    match result {
                        Ok(value) => {
                            self.channel_pair_code = string(&value, "code");
                            self.channel_pair_project = string(&value, "projectName");
                            self.channel_pair_error.clear();
                            module.toasts.success(module.ctx, t!("配对码已生成"));
                        }
                        Err(error) => {
                            self.channel_pair_code.clear();
                            self.channel_pair_error = error;
                        }
                    }
                }
                Event::PairCode { generation, result } if generation == self.generation => {
                    self.busy.remove("hub-pair");
                    match result {
                        Ok(value) => {
                            self.pair_code = string(&value, "code");
                            self.pair_expires = value.get("expiresIn").and_then(Value::as_i64);
                            self.pair_uri = string(&value, "pairUri");
                            let qr_url = string(&value, "qrcodeUrl");
                            self.pair_qr = if qr_url.is_empty() {
                                None
                            } else {
                                decode_data_image(&qr_url, module.ctx)
                            };
                            self.pair_deadline = self.pair_expires.map(|secs| {
                                Instant::now() + Duration::from_secs(secs.max(0) as u64)
                            });
                        }
                        Err(error) => {
                            self.errors.insert("hub".into(), error);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn status_card(&self, ui: &mut egui::Ui, theme: &Theme, channel: &str) {
        let Some(status) = self.status.get(channel) else {
            return;
        };
        modules::section(ui, theme, t!("运行状态"), "", |ui| {
            ui.horizontal_wrapped(|ui| {
                Badge::new(if boolean(status, "enabled", false) {
                    t!("已启用")
                } else {
                    t!("未启用")
                })
                .tone(if boolean(status, "enabled", false) {
                    Tone::Success
                } else {
                    Tone::Neutral
                })
                .show(ui);
                Badge::new(if boolean(status, "running", false) {
                    t!("桥接运行中")
                } else {
                    t!("桥接未运行")
                })
                .tone(if boolean(status, "running", false) {
                    Tone::Success
                } else {
                    Tone::Neutral
                })
                .show(ui);
                if channel == "weixin" {
                    let count = status
                        .get("bindingCount")
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    Badge::new(crate::i18n::fill(
                        t!("{count} 个项目绑定"),
                        &[("count", count.to_string())],
                    ))
                    .show(ui);
                }
            });
            let last_disconnect = status
                .get("lastDisconnect")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            if last_disconnect > 0 {
                ui.add_space(8.0);
                Notice::warning(t!("曾断线重连"))
                    .body(t!(
                        "离线期间的消息可能丢失（微信按游标补收，飞书自动补齐历史）。"
                    ))
                    .show(ui);
            }
        });
    }

    fn weixin_accounts(
        &mut self,
        ui: &mut egui::Ui,
        module: &mut ModuleCtx<'_>,
        form: &Value,
        projects: &[ProjectDto],
    ) {
        let accounts = self
            .status
            .get("weixin")
            .and_then(|status| status.get("accounts"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut add = false;
        let mut bind = None;
        let mut delete = None;
        modules::section(
            ui,
            theme(module),
            t!("微信账号"),
            t!("扫码连接账号，并绑定到项目。"),
            |ui| {
                if Button::primary(t!("添加微信账号"))
                    .icon(Icon::Plus)
                    .show(ui)
                    .clicked()
                {
                    add = true;
                }
                ui.add_space(8.0);
                if accounts.is_empty() {
                    ui.label(
                        RichText::new(t!("还没有微信账号，扫码添加后可绑定项目。"))
                            .font(module.theme.font_id(TextRole::Caption))
                            .color(module.theme.palette.label_tertiary),
                    );
                }
                for account in accounts {
                    let id = string(&account, "accountId");
                    let current = string(&account, "projectId");
                    modules::section(ui, module.theme, "", "", |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(account_label(&id)).strong());
                            if Button::danger(t!("删除账号"))
                                .size(ControlSize::Small)
                                .show(ui)
                                .clicked()
                            {
                                delete = Some(id.clone());
                            }
                        });
                        ui.add_space(8.0);
                        let options = project_options(&current, projects, true);
                        select_value(
                            ui,
                            module.theme,
                            t!("绑定项目"),
                            &current,
                            &options,
                            |value| {
                                bind = Some((id.clone(), value));
                            },
                        );
                    });
                    ui.add_space(8.0);
                }
                let _ = form;
            },
        );
        if add {
            self.login_attempt = self.login_attempt.wrapping_add(1);
            self.login = Some(WeixinLogin {
                project_id: projects
                    .first()
                    .map(|project| project.id.clone())
                    .unwrap_or_default(),
                ..Default::default()
            });
        }
        if let Some((account, project)) = bind {
            self.update_account(module, account, project);
        }
        if let Some(account) = delete {
            self.logout_account = Some(account);
        }
    }

    fn update_account(&mut self, module: &mut ModuleCtx<'_>, account: String, project: String) {
        if self.busy.contains("weixin-account") {
            return;
        }
        if !module.network {
            if let Some(status) = self.status.get_mut("weixin") {
                if let Some(accounts) = status.get_mut("accounts").and_then(Value::as_array_mut) {
                    for item in accounts {
                        if string(item, "accountId") == account {
                            item["projectId"] = json!(project);
                        }
                    }
                }
            }
            return;
        }
        self.busy.insert("weixin-account".into());
        let api = module.api.clone();
        let tx = self.tx.clone();
        let ctx = module.ctx.clone();
        let generation = self.generation;
        std::thread::spawn(move || {
            let result = api
                .put_value(
                    &format!("/channels/weixin/accounts/{account}"),
                    json!({"projectId":project}),
                )
                .and_then(|_| api.get_json("/channels/weixin/status"));
            let _ = tx.send(Event::Saved {
                channel: "weixin".into(),
                generation,
                result,
            });
            ctx.request_repaint();
        });
    }

    fn start_login(&mut self, module: &mut ModuleCtx<'_>) {
        let Some(login) = self.login.as_ref() else {
            return;
        };
        if self.busy.contains("weixin-login") {
            return;
        }
        if !module.network {
            login_demo(self, module);
            return;
        }
        self.busy.insert("weixin-login".into());
        let api = module.api.clone();
        let attempt = self.login_attempt;
        let project = login.project_id.clone();
        spawn(&self.tx, module.ctx, move || {
            let result =
                api.post_value("/channels/weixin/login/start", json!({"projectId":project}));
            Event::LoginStarted { attempt, result }
        });
    }

    fn wait_login(&mut self, module: &mut ModuleCtx<'_>, verify: bool) {
        let Some(login) = self.login.as_mut() else {
            return;
        };
        if login.session_key.is_empty() || login.waiting {
            return;
        }
        login.waiting = true;
        login.needs_verify = false;
        self.busy.insert("weixin-login".into());
        let api = module.api.clone();
        let attempt = self.login_attempt;
        let session = login.session_key.clone();
        let verify_code = if verify {
            login.verify_code.clone()
        } else {
            String::new()
        };
        spawn(&self.tx, module.ctx, move || {
            let result = api.post_value(
                "/channels/weixin/login/wait",
                json!({"sessionKey":session,"verifyCode":verify_code,"timeoutMs":180000}),
            );
            Event::LoginWait { attempt, result }
        });
    }

    fn weixin_login_dialog(&mut self, module: &mut ModuleCtx<'_>, projects: &[ProjectDto]) {
        let Some(mut login) = self.login.clone() else {
            return;
        };
        let mut open = true;
        let mut start = false;
        let mut wait = false;
        let mut cancel = false;
        danmo_ui::widgets::Dialog::new("native-weixin-login", t!("添加微信账号"))
            .width(400.0)
            .close_on_backdrop(false)
            .show(module.ctx, &mut open, |ui| {
                if login.session_key.is_empty() {
                    ui.label(t!("选择接收新账号消息的项目。"));
                    ui.add_space(12.0);
                    let current_project = login.project_id.clone();
                    let options = project_options(&current_project, projects, false);
                    select_value(
                        ui,
                        module.theme,
                        t!("项目"),
                        &current_project,
                        &options,
                        |value| login.project_id = value,
                    );
                    ui.add_space(16.0);
                    if Button::primary(t!("开始扫码登录"))
                        .enabled(
                            !login.project_id.is_empty() && !self.busy.contains("weixin-login"),
                        )
                        .loading(self.busy.contains("weixin-login"))
                        .full_width()
                        .show(ui)
                        .clicked()
                    {
                        start = true;
                    }
                } else {
                    ui.label(t!("使用微信扫描二维码，并在手机上确认。"));
                    ui.add_space(12.0);
                    if let Some(texture) = &login.qrcode {
                        ui.vertical_centered(|ui| {
                            ui.add(egui::Image::new((texture.id(), egui::vec2(220.0, 220.0))));
                        });
                    } else if !login.qrcode_url.is_empty() {
                        ui.hyperlink_to(t!("打开二维码"), &login.qrcode_url);
                    }
                    if login.waiting {
                        ui.horizontal(|ui| {
                            Spinner::new().show(ui);
                            ui.label(t!("等待扫码确认…"));
                        });
                    }
                    if login.needs_verify {
                        ui.add_space(8.0);
                        TextInput::new(&mut login.verify_code)
                            .label(t!("微信验证码"))
                            .placeholder(t!("输入手机显示的验证码"))
                            .show(ui);
                        ui.add_space(8.0);
                        if Button::primary(t!("提交验证码"))
                            .enabled(!login.verify_code.trim().is_empty())
                            .full_width()
                            .show(ui)
                            .clicked()
                        {
                            wait = true;
                        }
                    }
                }
                if !login.message.is_empty() {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(&login.message).color(module.theme.palette.label_secondary),
                    );
                }
                ui.add_space(12.0);
                if Button::new(t!("取消")).show(ui).clicked() {
                    cancel = true;
                }
            });
        self.login = Some(login);
        if start {
            self.start_login(module);
        }
        if wait {
            self.wait_login(module, true);
        }
        if cancel || !open {
            self.login_attempt = self.login_attempt.wrapping_add(1);
            self.busy.remove("weixin-login");
            self.login = None;
        }
    }

    fn weixin_logout_dialog(&mut self, module: &mut ModuleCtx<'_>) {
        let Some(account) = self.logout_account.clone() else {
            return;
        };
        let mut open = true;
        if danmo_ui::widgets::confirm(
            module.ctx,
            "native-weixin-logout",
            &mut open,
            t!("删除微信账号"),
            t!("删除后，该账号的消息绑定也会失效。"),
            t!("确认删除"),
            crate::i18n::tr("取消"),
            true,
        ) {
            self.logout_account = None;
            if module.network {
                let api = module.api.clone();
                let generation = self.generation;
                spawn(&self.tx, module.ctx, move || {
                    let result = api
                        .post_value("/channels/weixin/logout", json!({"accountId":account}))
                        .and_then(|_| api.get_json("/channels/weixin/status"));
                    Event::Saved {
                        channel: "weixin".into(),
                        generation,
                        result,
                    }
                });
            } else {
                if let Some(status) = self.status.get_mut("weixin") {
                    if let Some(accounts) = status.get_mut("accounts").and_then(Value::as_array_mut)
                    {
                        accounts.retain(|item| string(item, "accountId") != account);
                    }
                }
                self.reload("weixin", module);
            }
        } else if !open {
            self.logout_account = None;
        }
    }

    fn test_connection(&mut self, channel: &str, module: &mut ModuleCtx<'_>) {
        if !module.network || self.busy.contains(&format!("test-{channel}")) {
            return;
        }
        self.busy.insert(format!("test-{channel}"));
        let api = module.api.clone();
        let generation = self.generation;
        let channel = channel.to_owned();
        spawn(&self.tx, module.ctx, move || {
            let result = api.post_value(&format!("/channels/{channel}/test"), json!({}));
            Event::ChannelTest {
                channel,
                generation,
                result,
            }
        });
    }

    fn generate_channel_pair_code(&mut self, module: &mut ModuleCtx<'_>, project_id: &str) {
        if !module.network || project_id.is_empty() || self.busy.contains("channel-pair") {
            return;
        }
        self.busy.insert("channel-pair".into());
        self.channel_pair_error.clear();
        let api = module.api.clone();
        let generation = self.generation;
        let project_id = project_id.to_owned();
        spawn(&self.tx, module.ctx, move || {
            let result = api.post_value("/channels/pair/code", json!({"projectId": project_id}));
            Event::ChannelPairCode { generation, result }
        });
    }

    fn connection_pair_section(
        &mut self,
        ui: &mut egui::Ui,
        module: &mut ModuleCtx<'_>,
        channel: &str,
        form: &Value,
    ) {
        let test_key = format!("test-{channel}");
        let test_busy = self.busy.contains(&test_key);
        let test_result = self.test_results.get(channel).cloned();
        let project_id = text(form, "projectId", "");
        let pair_busy = self.busy.contains("channel-pair");
        let pair_code = self.channel_pair_code.clone();
        let pair_project = self.channel_pair_project.clone();
        let pair_error = self.channel_pair_error.clone();
        let mut do_test = false;
        let mut do_pair = false;
        let mut do_copy = false;
        modules::section(ui, module.theme, t!("连接与配对"), "", |ui| {
            if Button::new(t!("测试连接"))
                .loading(test_busy)
                .enabled(!test_busy)
                .show(ui)
                .clicked()
            {
                do_test = true;
            }
            if let Some(result) = &test_result {
                ui.add_space(8.0);
                if let Some(steps) = result.get("steps").and_then(Value::as_array) {
                    for step in steps {
                        let ok = boolean(step, "ok", false);
                        let name = string(step, "name");
                        let detail = string(step, "detail");
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(if ok { "✓" } else { "✗" }).strong());
                            ui.label(format!("{name}：{detail}"));
                        });
                    }
                }
            }
            ui.add_space(12.0);
            if Button::new(t!("生成配对码"))
                .enabled(!project_id.is_empty() && !pair_busy)
                .loading(pair_busy)
                .show(ui)
                .clicked()
            {
                do_pair = true;
            }
            ui.label(
                RichText::new(t!(
                    "在任意渠道会话发送 /pair <配对码>，即可把该会话绑定到所选项目。"
                ))
                .small()
                .color(module.theme.palette.label_secondary),
            );
            if !pair_error.is_empty() {
                ui.add_space(8.0);
                Notice::danger(t!("配对码生成失败"))
                    .body(pair_error.as_str())
                    .show(ui);
            }
            if !pair_code.is_empty() {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&pair_code).strong().size(22.0));
                    if Button::new(t!("复制指令")).show(ui).clicked() {
                        do_copy = true;
                    }
                    if !pair_project.is_empty() {
                        ui.label(
                            RichText::new(format!("→ {pair_project}"))
                                .color(module.theme.palette.label_secondary),
                        );
                    }
                });
                ui.label(
                    RichText::new(t!("5 分钟内有效，一次性使用。"))
                        .small()
                        .color(module.theme.palette.label_secondary),
                );
            }
        });
        if do_test {
            self.test_connection(channel, module);
        }
        if do_pair {
            self.generate_channel_pair_code(module, &project_id);
        }
        if do_copy {
            module.ctx.copy_text(format!("/pair {pair_code}"));
        }
    }
    fn hub_form(&mut self, ui: &mut egui::Ui, module: &mut ModuleCtx<'_>, form: &mut Value) {
        let status = self.status.get("hub").cloned().unwrap_or_default();
        modules::section(
            ui,
            module.theme,
            t!("Hub 连接"),
            t!("通过远程 Hub 访问此 Work 实例。"),
            |ui| {
                toggle_value(
                    ui,
                    module.theme,
                    t!("启用远程访问"),
                    t!("允许此设备连接 Hub。"),
                    form,
                    "enabled",
                );
                ui.add_space(12.0);
                text_value(
                    ui,
                    module.theme,
                    "Hub URL",
                    form,
                    "hubUrl",
                    "https://hub.example.com",
                    false,
                );
                ui.add_space(12.0);
                text_value(
                    ui,
                    module.theme,
                    t!("本地 API 地址"),
                    form,
                    "localBase",
                    "http://127.0.0.1:7801",
                    false,
                );
                ui.add_space(12.0);
                toggle_value(
                    ui,
                    module.theme,
                    t!("跳过 TLS 证书校验"),
                    t!("仅限受控开发环境。"),
                    form,
                    "tlsInsecure",
                );
                if boolean(form, "tlsInsecure", false) {
                    ui.add_space(8.0);
                    Notice::warning(t!("TLS 校验已关闭"))
                        .body(t!("中间人可以窃取设备凭据；不要在公共网络或生产环境使用。"))
                        .show(ui);
                }
            },
        );
        ui.add_space(12.0);
        modules::section(ui, module.theme, t!("设备与配对"), "", |ui| {
            ui.horizontal_wrapped(|ui| {
                Badge::new(if boolean(&status, "connected", false) {
                    t!("Hub 已连接")
                } else {
                    t!("Hub 未连接")
                })
                .tone(if boolean(&status, "connected", false) {
                    Tone::Success
                } else {
                    Tone::Neutral
                })
                .show(ui);
                let device = string(&status, "deviceId");
                if !device.is_empty() {
                    Badge::new(device).show(ui);
                }
            });
            let error = string(&status, "lastError");
            if !error.is_empty() {
                ui.add_space(8.0);
                Notice::danger(t!("Hub 连接错误"))
                    .body(error.as_str())
                    .show(ui);
            }
            ui.add_space(12.0);
            let can_pair =
                boolean(&status, "enabled", false) && boolean(&status, "connected", false);
            if Button::primary(t!("生成配对码"))
                .enabled(can_pair && !self.busy.contains("hub-pair"))
                .show(ui)
                .clicked()
            {
                self.generate_pair_code(module);
            }
            if !self.pair_code.is_empty() {
                ui.add_space(12.0);
                if let Some(texture) = &self.pair_qr {
                    ui.vertical_centered(|ui| {
                        ui.add(egui::Image::new((texture.id(), egui::vec2(180.0, 180.0))));
                    });
                    ui.add_space(8.0);
                }
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&self.pair_code).strong().size(22.0));
                    if Button::new(t!("复制配对码")).show(ui).clicked() {
                        module.ctx.copy_text(self.pair_code.clone());
                    }
                    if !self.pair_uri.is_empty()
                        && Button::new(t!("复制配对链接")).show(ui).clicked()
                    {
                        module.ctx.copy_text(self.pair_uri.clone());
                    }
                });
                let remaining = self
                    .pair_deadline
                    .map(|deadline| deadline.saturating_duration_since(Instant::now()).as_secs());
                match remaining {
                    Some(0) => {
                        ui.label(
                            RichText::new(t!("配对码已过期，请重新生成"))
                                .color(module.theme.palette.label_secondary),
                        );
                    }
                    Some(secs) => {
                        ui.label(crate::i18n::fill(
                            t!("{expires} 秒内有效"),
                            &[("expires", secs.to_string())],
                        ));
                    }
                    None => {}
                }
                ui.label(
                    RichText::new(t!("手机扫码或点击配对链接即可连接，无需手输。"))
                        .small()
                        .color(module.theme.palette.label_secondary),
                );
            }
            if !string(&status, "deviceId").is_empty() {
                ui.add_space(12.0);
                if Button::danger(t!("撤销设备配对")).show(ui).clicked() {
                    self.revoke_open = true;
                }
            }
        });
    }

    fn generate_pair_code(&mut self, module: &mut ModuleCtx<'_>) {
        if !module.network {
            self.pair_code = "DEMO-PAIR".into();
            self.pair_expires = Some(300);
            return;
        }
        self.busy.insert("hub-pair".into());
        let api = module.api.clone();
        let generation = self.generation;
        spawn(&self.tx, module.ctx, move || {
            let result = api.post_value("/remote/pair/code", json!({}));
            Event::PairCode { generation, result }
        });
    }

    fn hub_revoke_dialog(&mut self, module: &mut ModuleCtx<'_>) {
        let mut open = self.revoke_open;
        if danmo_ui::widgets::confirm(
            module.ctx,
            "native-hub-revoke",
            &mut open,
            t!("撤销设备配对"),
            t!("现有配对令牌将失效，需要重新配对。"),
            t!("确认撤销"),
            crate::i18n::tr("取消"),
            true,
        ) {
            self.revoke_open = false;
            if module.network {
                let api = module.api.clone();
                let generation = self.generation;
                spawn(&self.tx, module.ctx, move || {
                    let result = api
                        .post_value("/remote/pair/revoke", json!({}))
                        .and_then(|_| api.get_json("/remote/status"));
                    Event::Saved {
                        channel: "hub".into(),
                        generation,
                        result,
                    }
                });
            } else {
                self.pair_code.clear();
                self.pair_expires = None;
            }
        } else if !open {
            self.revoke_open = false;
        }
    }
}

fn spawn(
    ctx_tx: &Sender<Event>,
    ctx: &egui::Context,
    work: impl FnOnce() -> Event + Send + 'static,
) {
    let tx = ctx_tx.clone();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let _ = tx.send(work());
        ctx.request_repaint();
    });
}

fn status_path(channel: &str) -> String {
    if channel == "hub" {
        "/remote/status".into()
    } else {
        format!("/channels/{channel}/status")
    }
}
fn save_path(channel: &str) -> String {
    if channel == "hub" {
        "/remote".into()
    } else {
        format!("/channels/{channel}")
    }
}
fn initial_form(
    channel: &str,
    status: &Value,
    agents: &[AgentDto],
    models: &[ModelDto],
    projects: &[ProjectDto],
) -> Value {
    let mut form = status.clone();
    for key in ["appSecret", "secret", "clientSecret"] {
        form[key] = json!("");
    }
    if channel != "hub" {
        let users = form
            .get("allowedUsers")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        form["allowedUsers"] = json!(users);
    }
    if channel != "hub" {
        if text(&form, "defaultAgentId", "").is_empty() {
            if let Some(agent) = agents
                .iter()
                .find(|agent| agent.mode != "subagent")
                .or_else(|| agents.first())
            {
                form["defaultAgentId"] = json!(agent.id);
            }
        }
        if text(&form, "defaultModelId", "").is_empty() {
            if let Some(model) = models.iter().find(|model| model.id.contains('/')) {
                form["defaultModelId"] = json!(model.id);
            }
        }
        if channel != "weixin" && text(&form, "projectId", "").is_empty() {
            if let Some(project) = projects.first() {
                form["projectId"] = json!(project.id);
            }
        }
    }
    match channel {
        "feishu" => {
            form["domain"] = json!(text(&form, "domain", "feishu"));
            form["richProgress"] = json!(boolean(&form, "richProgress", true));
        }
        "wecom" => form["autoApprove"] = json!(boolean(&form, "autoApprove", true)),
        "qq" => {
            let deny = form
                .get("groupDenyTools")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            form["groupDenyTools"] = json!(deny);
            form["requireMention"] = json!(boolean(&form, "requireMention", true));
            form["nativeC2cStream"] = json!(boolean(&form, "nativeC2cStream", true));
        }
        "hub" => form["localBase"] = json!(text(&form, "localBase", "http://127.0.0.1:7801")),
        _ => {}
    }
    form
}

fn routing_form(
    ui: &mut egui::Ui,
    theme: &Theme,
    channel: &str,
    form: &mut Value,
    agents: &[AgentDto],
    models: &[ModelDto],
    projects: &[ProjectDto],
) {
    modules::section(
        ui,
        theme,
        t!("消息路由"),
        t!("选择渠道消息使用的主 Agent、模型和项目。"),
        |ui| {
            toggle_value(ui, theme, t!("启用渠道"), "", form, "enabled");
            ui.add_space(12.0);
            let current_agent = text(form, "defaultAgentId", "");
            let options = agent_options(&current_agent, agents);
            select_value(
                ui,
                theme,
                t!("主 Agent"),
                &current_agent,
                &options,
                |value| form["defaultAgentId"] = json!(value),
            );
            ui.add_space(12.0);
            let current_model = text(form, "defaultModelId", "");
            let options = model_options(&current_model, models);
            select_value(
                ui,
                theme,
                t!("默认模型"),
                &current_model,
                &options,
                |value| form["defaultModelId"] = json!(value),
            );
            if channel != "weixin" {
                ui.add_space(12.0);
                let current_project = text(form, "projectId", "");
                let options = project_options(&current_project, projects, false);
                select_value(
                    ui,
                    theme,
                    t!("默认项目"),
                    &current_project,
                    &options,
                    |value| form["projectId"] = json!(value),
                );
            }
            ui.add_space(12.0);
            toggle_value(
                ui,
                theme,
                t!("自动批准"),
                t!("渠道会话中的审批按此策略执行。"),
                form,
                "autoApprove",
            );
            ui.add_space(12.0);
            text_value(
                ui,
                theme,
                t!("用户白名单"),
                form,
                "allowedUsers",
                t!("逗号分隔的用户 ID，留空不限制"),
                false,
            );
        },
    );
}

fn feishu_form(ui: &mut egui::Ui, theme: &Theme, form: &mut Value) {
    modules::section(ui, theme, t!("飞书应用"), "", |ui| {
        let domain = text(form, "domain", "feishu");
        select_value(
            ui,
            theme,
            t!("服务区域"),
            &domain,
            &[
                ("feishu".into(), t!("飞书").into()),
                ("lark".into(), "Lark".into()),
            ],
            |value| form["domain"] = json!(value),
        );
        ui.add_space(12.0);
        text_value(ui, theme, "App ID", form, "appId", "cli_…", false);
        ui.add_space(12.0);
        let hint = if boolean(form, "hasAppSecret", false) {
            t!("留空保留已保存的 App Secret")
        } else {
            t!("输入 App Secret")
        };
        text_value(ui, theme, "App Secret", form, "appSecret", hint, true);
        ui.add_space(12.0);
        toggle_value(
            ui,
            theme,
            t!("富文本进度"),
            t!("使用卡片展示执行进度。"),
            form,
            "richProgress",
        );
        setup_guidance(ui, "feishu");
    });
}
fn wecom_form(ui: &mut egui::Ui, theme: &Theme, form: &mut Value) {
    modules::section(ui, theme, t!("企业微信机器人"), "", |ui| {
        text_value(ui, theme, "Bot ID", form, "botId", "bot_…", false);
        ui.add_space(12.0);
        let hint = if boolean(form, "hasSecret", false) {
            t!("留空保留已保存的 Secret")
        } else {
            t!("输入 Secret")
        };
        text_value(ui, theme, "Secret", form, "secret", hint, true);
        ui.add_space(12.0);
        text_value(ui, theme, "WebSocket URL", form, "wsUrl", "wss://…", false);
        setup_guidance(ui, "wecom");
    });
}
fn qq_form(ui: &mut egui::Ui, theme: &Theme, form: &mut Value) {
    modules::section(ui, theme, t!("QQ 机器人"), "", |ui| {
        text_value(ui, theme, "App ID", form, "appId", "QQ App ID", false);
        ui.add_space(12.0);
        let hint = if boolean(form, "hasClientSecret", false) {
            t!("留空保留已保存的 Client Secret")
        } else {
            t!("输入 Client Secret")
        };
        text_value(ui, theme, "Client Secret", form, "clientSecret", hint, true);
        ui.add_space(12.0);
        text_value(
            ui,
            theme,
            t!("群聊禁用工具"),
            form,
            "groupDenyTools",
            "exec_shell, write_file",
            false,
        );
        ui.add_space(12.0);
        toggle_value(ui, theme, t!("群聊需要 @提及"), "", form, "requireMention");
        ui.add_space(12.0);
        toggle_value(
            ui,
            theme,
            t!("原生 C2C 流式响应"),
            "",
            form,
            "nativeC2cStream",
        );
        setup_guidance(ui, "qq");
    });
}

fn setup_guidance(ui: &mut egui::Ui, channel: &str) {
    ui.add_space(8.0);
    ui.collapsing(t!("配置指引"), |ui| match channel {
        "feishu" => {
            ui.hyperlink_to(t!("飞书开放平台"), "https://open.feishu.cn/app");
            ui.label(t!("1. 创建企业自建应用，启用机器人能力"));
            ui.label(t!(
                "2. 权限：im:message、im:message:send_as_bot、im:resource（文件上传下载）；流式打字机另需 cardkit:card:write"
            ));
            ui.label(t!(
                "3. 事件订阅选长连接模式：im.message.receive_v1、card.action.trigger"
            ));
            ui.label(t!("4. 发布应用后，将 App ID / App Secret 填入上方"));
        }
        "wecom" => {
            ui.hyperlink_to(
                t!("企业微信管理后台"),
                "https://work.weixin.qq.com/wework_admin/frame",
            );
            ui.label(t!("应用管理 → 智能机器人 → 创建机器人，连接方式选长连接"));
            ui.label(t!("将 Bot ID / Secret 填入上方；私有部署企业可自定义 WebSocket URL"));
        }
        "qq" => {
            ui.hyperlink_to(t!("QQ 机器人开放平台"), "https://q.qq.com");
            ui.label(t!("创建机器人后获取 App ID / Client Secret"));
            ui.label(t!(
                "正式环境默认启用 IP 白名单：把本机出口 IP 加入白名单，否则无法连接"
            ));
            ui.label(t!("沙箱联调可用环境变量 WORK_QQ_API_BASE 覆盖接入域名"));
        }
        _ => {}
    });
}
fn text_value(
    ui: &mut egui::Ui,
    theme: &Theme,
    label: &str,
    form: &mut Value,
    key: &str,
    placeholder: &str,
    password: bool,
) {
    modules::setting_row(ui, theme, label, "", |ui| {
        let mut value = text(form, key, "");
        if TextInput::new(&mut value)
            .accessible_name(label)
            .placeholder(placeholder)
            .password(password)
            .show(ui)
            .changed()
        {
            form[key] = json!(value);
        }
    });
}
fn toggle_value(
    ui: &mut egui::Ui,
    theme: &Theme,
    label: &str,
    description: &str,
    form: &mut Value,
    key: &str,
) {
    let mut value = boolean(form, key, false);
    if modules::setting_toggle(ui, theme, label, description, &mut value) {
        form[key] = json!(value);
    }
}
fn select_value(
    ui: &mut egui::Ui,
    theme: &Theme,
    label: &str,
    current: &str,
    options: &[(String, String)],
    on_change: impl FnOnce(String),
) {
    modules::setting_row(ui, theme, label, "", |ui| {
        let mut selected = current.to_owned();
        let borrowed = options
            .iter()
            .map(|(id, name)| (id.clone(), name.as_str()))
            .collect::<Vec<_>>();
        if Select::new(label, &mut selected, &borrowed)
            .width(ui.available_width())
            .show(ui)
            .changed()
        {
            on_change(selected);
        }
    });
}

fn agent_options(current: &str, agents: &[AgentDto]) -> Vec<(String, String)> {
    let mut out = agents
        .iter()
        .filter(|agent| agent.mode != "subagent")
        .map(|agent| (agent.id.clone(), agent.name.clone()))
        .collect::<Vec<_>>();
    retain_current(&mut out, current);
    out
}
fn model_options(current: &str, models: &[ModelDto]) -> Vec<(String, String)> {
    let mut out = models
        .iter()
        .map(|model| (model.id.clone(), model.name.clone()))
        .collect::<Vec<_>>();
    retain_current(&mut out, current);
    out
}
fn project_options(current: &str, projects: &[ProjectDto], unbound: bool) -> Vec<(String, String)> {
    let mut out = projects
        .iter()
        .map(|project| (project.id.clone(), project.name.clone()))
        .collect::<Vec<_>>();
    if unbound {
        out.insert(0, (String::new(), t!("未绑定").to_owned()));
    }
    retain_current(&mut out, current);
    out
}
fn retain_current(options: &mut Vec<(String, String)>, current: &str) {
    if !current.is_empty() && !options.iter().any(|(id, _)| id == current) {
        options.push((current.to_owned(), current.to_owned()));
    }
}

fn validate(channel: &str, form: &Value) -> Option<String> {
    if !boolean(form, "enabled", false) {
        return None;
    }
    if channel == "hub" {
        return text(form, "hubUrl", "")
            .is_empty()
            .then(|| t!("启用 Hub 前请填写 Hub URL。").to_owned());
    }
    if text(form, "defaultAgentId", "").is_empty() {
        return Some(t!("启用渠道前请选择主 Agent。").into());
    }
    if !text(form, "defaultModelId", "").contains('/') {
        return Some(t!("请选择 provider/model 形式的默认模型。").into());
    }
    if matches!(channel, "feishu" | "wecom" | "qq") && text(form, "projectId", "").is_empty() {
        return Some(t!("启用渠道前请选择默认项目。").into());
    }
    let (credential, present) = match channel {
        "feishu" => ("appSecret", boolean(form, "hasAppSecret", false)),
        "wecom" => ("secret", boolean(form, "hasSecret", false)),
        "qq" => ("clientSecret", boolean(form, "hasClientSecret", false)),
        _ => ("", true),
    };
    if !credential.is_empty() && text(form, credential, "").is_empty() && !present {
        return Some(t!("启用渠道前请填写凭据。").into());
    }
    if channel == "feishu" && text(form, "appId", "").is_empty() {
        return Some(t!("请填写 App ID。").into());
    }
    if channel == "wecom" && text(form, "botId", "").is_empty() {
        return Some(t!("请填写 Bot ID。").into());
    }
    if channel == "qq" && text(form, "appId", "").is_empty() {
        return Some(t!("请填写 App ID。").into());
    }
    None
}

fn string(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}
fn text(value: &Value, key: &str, default: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or(default)
        .trim()
        .to_owned()
}
fn boolean(value: &Value, key: &str, default: bool) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(default)
}
fn theme<'a>(module: &'a ModuleCtx<'a>) -> &'a Theme {
    module.theme
}
fn account_label(id: &str) -> String {
    let value = id
        .strip_suffix("_im.bot")
        .or_else(|| id.strip_suffix("@im.bot"))
        .unwrap_or(id);
    if value.is_empty() {
        id.into()
    } else {
        value.into()
    }
}

fn decode_data_image(url: &str, ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let encoded = url.strip_prefix("data:image/png;base64,")?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    let image = image::load_from_memory(&bytes).ok()?.to_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    let image = egui::ColorImage::from_rgba_unmultiplied(size, image.as_flat_samples().as_slice());
    Some(ctx.load_texture("native-weixin-qrcode", image, egui::TextureOptions::LINEAR))
}

fn login_demo(module: &mut ChannelsModule, ctx: &mut ModuleCtx<'_>) {
    module.busy.remove("weixin-login");
    module.login = None;
    if let Some(status) = module.status.get_mut("weixin") {
        let accounts = status["accounts"].as_array_mut();
        if let Some(accounts) = accounts {
            accounts.push(json!({"accountId":"demo_im.bot","projectId":"demo-project"}));
        }
    }
    ctx.toasts
        .success(ctx.ctx, t!("微信账号已连接（演示数据）"));
}

fn demo_status(channel: &str, _module: &ModuleCtx<'_>) -> Value {
    match channel {
        "weixin" => json!({"enabled":false,"running":false,"accounts":[],"bindingCount":0}),
        "feishu" => json!({"enabled":false,"running":false,"domain":"feishu","richProgress":true}),
        "wecom" => json!({"enabled":false,"running":false,"autoApprove":true}),
        "qq" => {
            json!({"enabled":false,"running":false,"requireMention":true,"nativeC2cStream":true})
        }
        "hub" => json!({"enabled":false,"connected":false,"localBase":"http://127.0.0.1:7801"}),
        _ => json!({}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_validation_honors_existing_secrets() {
        let mut form = json!({"enabled":true,"defaultAgentId":"team","defaultModelId":"deepseek/deepseek-flash","projectId":"p1","appId":"app","appSecret":"","hasAppSecret":true});
        assert_eq!(validate("feishu", &form), None);
        form["hasAppSecret"] = json!(false);
        assert!(validate("feishu", &form).is_some());
        assert!(validate("feishu", &json!({"enabled":false})).is_none());
    }

    #[test]
    fn hub_uses_remote_routes_and_defaults() {
        assert_eq!(status_path("hub"), "/remote/status");
        assert_eq!(save_path("hub"), "/remote");
        let form = initial_form("hub", &json!({}), &[], &[], &[]);
        assert_eq!(text(&form, "localBase", ""), "http://127.0.0.1:7801");
    }
}
