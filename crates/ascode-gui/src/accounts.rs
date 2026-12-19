//! GitHub sign-in, shown as a small dialog and summarised in the Accounts menu.
//!
//! The device flow runs on a background thread so the UI keeps painting while
//! GitHub waits for the code to be typed.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError};

use ascode_auth::{Account, Credential, DeviceCode, TokenStore};
use eframe::egui::{self, Color32, RichText};

use crate::chrome;
use crate::icons;

/// Events the background sign-in thread sends back.
enum Event {
    Code(DeviceCode),
    Token(String),
    Failed(String),
}

pub enum Action {
    None,
    // Boxed: `Credential` is 232 bytes and this enum is returned every frame.
    SignedIn(Box<Credential>),
    SignedOut,
    Message(String),
}

/// What a stored credential says about how the user signed in.
///
/// The old page printed the scope list and fell back to the word "token" when
/// GitHub returned no scopes, which is how a device-flow sign-in ended up
/// claiming to be a token sign-in.
pub fn method_label(method: &str) -> String {
    match method {
        "device" => "Signed in with a device code".into(),
        "loopback" => "Signed in through the browser".into(),
        "token" => "Signed in with a personal access token".into(),
        "" => "Signed in (method not recorded)".into(),
        other => format!("Signed in with {other}"),
    }
}

/// Which dialog field a Paste button fills.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    ClientId,
    ClientSecret,
    Token,
}

pub struct State {
    store: TokenStore,
    pub credential: Option<Credential>,
    pub client_id: String,
    pub client_secret: String,
    pub pat: String,
    /// Set when a paste was attempted with an empty clipboard, so the dialog can
    /// say so instead of silently doing nothing.
    pub paste_hint: Option<String>,
    pub busy: bool,
    pub error: Option<String>,
    pub dialog: bool,
    device: Option<DeviceCode>,
    receiver: Option<Receiver<Event>>,
    pub token_visible: bool,
    /// Set when the loopback flow thread is listening.
    pub loopback_running: bool,
    just_signed_in: bool,
    avatar: Avatar,
    profile: Option<Receiver<Result<Credential, String>>>,
    pub profile_busy: bool,
}

/// Name, handle and company for the account page.
fn identity(ui: &mut egui::Ui, account: &Account, colors: &crate::Colors) {
    ui.label(
        RichText::new(
            account
                .name
                .clone()
                .unwrap_or_else(|| account.login.clone()),
        )
        .size(17.0)
        .color(colors.text)
        .strong(),
    );
    ui.label(
        RichText::new(format!("@{}", account.login))
            .size(12.5)
            .color(colors.muted),
    );
    if let Some(company) = account
        .company
        .as_ref()
        .filter(|text| !text.trim().is_empty())
    {
        ui.label(RichText::new(company).size(11.5).color(colors.muted));
    }
}

/// Repository and follower counts, when GitHub reported them.
fn profile_stats(ui: &mut egui::Ui, account: &Account, colors: &crate::Colors) {
    let mut parts: Vec<String> = Vec::new();
    if let Some(repos) = account.public_repos {
        parts.push(format!(
            "{repos} public {}",
            if repos == 1 {
                "repository"
            } else {
                "repositories"
            }
        ));
    }
    if let Some(followers) = account.followers {
        parts.push(format!("{followers} followers"));
    }
    if parts.is_empty() {
        ui.label(
            RichText::new("No profile details yet. Tap Refresh profile.")
                .size(11.5)
                .color(colors.muted),
        );
        return;
    }
    ui.label(
        RichText::new(parts.join("  ·  "))
            .size(12.0)
            .color(colors.text),
    );
}

/// The profile blurb, wrapped to the dialog width.
fn bio(ui: &mut egui::Ui, account: &Account, colors: &crate::Colors) {
    let Some(text) = account.bio.as_ref().filter(|text| !text.trim().is_empty()) else {
        return;
    };
    ui.label(RichText::new(text).size(11.5).color(colors.muted).italics());
}

/// The account picture, fetched once and cached on disk.
#[derive(Default)]
struct Avatar {
    login: String,
    texture: Option<egui::TextureHandle>,
    receiver: Option<Receiver<Result<Vec<u8>, String>>>,
    failed: bool,
}

impl Avatar {
    fn cache_path(login: &str) -> Option<PathBuf> {
        if login.is_empty() || login.contains('/') {
            return None;
        }
        Some(
            ascode_platform::PlatformPaths::resolve()
                .cache_dir
                .join(format!("avatar-{login}.png")),
        )
    }

    /// Start (or finish) a load for `login`.
    fn ensure(&mut self, ctx: &egui::Context, login: &str, url: Option<&str>) {
        if self.login != login {
            *self = Avatar {
                login: login.to_string(),
                ..Avatar::default()
            };
        }
        if self.texture.is_some() || self.receiver.is_some() || self.failed {
            self.poll(ctx);
            return;
        }
        if let Some(path) = Self::cache_path(login) {
            if let Ok(bytes) = std::fs::read(&path) {
                if self.upload(ctx, &bytes) {
                    return;
                }
            }
        }
        let Some(url) = url.map(str::to_string) else {
            self.failed = true;
            return;
        };
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(ascode_auth::fetch_bytes(&url).map_err(|error| error.to_string()));
        });
        self.receiver = Some(receiver);
        self.poll(ctx);
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let Some(receiver) = self.receiver.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(Ok(bytes)) => {
                if let Some(path) = Self::cache_path(&self.login) {
                    let _ = std::fs::create_dir_all(path.parent().unwrap_or(&path));
                    let _ = std::fs::write(&path, &bytes);
                }
                if !self.upload(ctx, &bytes) {
                    self.failed = true;
                }
                self.receiver = None;
            }
            Ok(Err(_)) => {
                self.failed = true;
                self.receiver = None;
            }
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            }
            Err(TryRecvError::Disconnected) => {
                self.failed = true;
                self.receiver = None;
            }
        }
    }

    fn upload(&mut self, ctx: &egui::Context, bytes: &[u8]) -> bool {
        let Ok(image) = image::load_from_memory(bytes) else {
            return false;
        };
        let image = image.to_rgba8();
        let (width, height) = image.dimensions();
        let pixels = egui::ColorImage::from_rgba_unmultiplied(
            [width as usize, height as usize],
            image.as_raw(),
        );
        self.texture = Some(ctx.load_texture(
            format!("avatar-{}", self.login),
            pixels,
            egui::TextureOptions::LINEAR,
        ));
        true
    }

    /// Paint the picture, or a placeholder with the login's first letter.
    fn show(&mut self, ui: &mut egui::Ui, size: f32, colors: &crate::Colors) {
        let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(size), egui::Sense::hover());
        ui.painter().rect_filled(rect, 10.0, colors.active);
        match &self.texture {
            Some(texture) => {
                ui.painter().image(
                    texture.id(),
                    rect,
                    egui::Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
            }
            None => {
                let letter = self
                    .login
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or_else(|| "?".into());
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    letter,
                    egui::FontId::proportional(size * 0.45),
                    colors.muted,
                );
            }
        }
    }
}

impl State {
    pub fn new(config_dir: PathBuf) -> Self {
        let store = TokenStore::new(config_dir);
        let credential = store.load();
        State {
            store,
            credential,
            client_id: String::new(),
            client_secret: String::new(),
            pat: String::new(),
            paste_hint: None,
            busy: false,
            error: None,
            dialog: false,
            device: None,
            receiver: None,
            token_visible: false,
            loopback_running: false,
            just_signed_in: false,
            avatar: Avatar::default(),
            profile: None,
            profile_busy: false,
        }
    }

    /// Re-read the profile (name, bio, repository count, avatar) from GitHub.
    pub fn refresh_profile(&mut self) {
        let Some(credential) = self.credential.clone() else {
            return;
        };
        let store = self.store.clone();
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = ascode_auth::refresh_account(&store, &credential)
                .map_err(|error| error.to_string());
            let _ = sender.send(result);
        });
        self.profile = Some(receiver);
        self.profile_busy = true;
        self.avatar = Avatar::default();
    }

    /// Poll a profile refresh; returns the new credential when it lands.
    pub fn poll_profile(&mut self) -> Option<Result<Credential, String>> {
        let receiver = self.profile.as_ref()?;
        let outcome = match receiver.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err("profile refresh stopped".into())),
        };
        if let Some(result) = &outcome {
            self.profile = None;
            self.profile_busy = false;
            match result {
                Ok(credential) => self.credential = Some(credential.clone()),
                Err(error) => self.error = Some(error.clone()),
            }
        }
        outcome
    }

    /// Take the client id and secret from settings (or the environment).
    ///
    /// The id falls back to the app AsCode ships with, so the dialog is ready to
    /// use; the secret is only needed by the loopback flow and never ships in
    /// the repository.
    pub fn configure(&mut self, settings: &ascode_config::Settings) {
        if self.client_id.trim().is_empty() {
            if let Some(id) = ascode_auth::client_id(settings.get_str("github.clientId")) {
                self.client_id = id;
            }
        }
        if self.client_secret.trim().is_empty() {
            if let Some(secret) =
                ascode_auth::client_secret(settings.get_str("github.clientSecret"))
            {
                self.client_secret = secret;
            }
        }
    }

    /// Paste / show / sign in, the three buttons that follow the token field.
    fn token_buttons(&mut self, ui: &mut egui::Ui) {
        if ui.small_button("Paste").clicked() {
            self.paste_into(Field::Token);
        }
        if ui
            .small_button(if self.token_visible { "Hide" } else { "Show" })
            .clicked()
        {
            self.token_visible = !self.token_visible;
        }
        if ui
            .add_enabled(
                !self.busy && !self.pat.trim().is_empty(),
                egui::Button::new("Sign in"),
            )
            .clicked()
        {
            self.start_token_sign_in();
        }
    }

    /// Paste into one of the dialog fields, reporting an empty clipboard.
    pub fn paste_into(&mut self, field: Field) {
        match crate::clipboard::read() {
            Some(text) => {
                let text = text.trim().to_string();
                match field {
                    Field::ClientId => self.client_id = text,
                    Field::ClientSecret => self.client_secret = text,
                    Field::Token => self.pat = text,
                }
                self.paste_hint = None;
            }
            None => {
                self.paste_hint =
                    Some("The clipboard is empty, or Android has not granted access.".into())
            }
        }
    }

    pub fn account(&self) -> Option<&Account> {
        self.credential
            .as_ref()
            .map(|credential| &credential.account)
    }

    pub fn token(&self) -> Option<String> {
        self.credential
            .as_ref()
            .map(|credential| credential.token.clone())
    }

    pub fn sign_out(&mut self) {
        let _ = self.store.clear();
        self.credential = None;
        self.device = None;
        self.error = None;
    }

    /// Start the device flow. Errors surface in the dialog.
    pub fn start_device_flow(&mut self) {
        let Some(client_id) = ascode_auth::client_id(Some(&self.client_id)) else {
            self.error = Some(format!(
                "No OAuth client id. Put one in settings under github.clientId or set {}.",
                ascode_auth::CLIENT_ID_ENV
            ));
            return;
        };
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || match ascode_auth::device_code(&client_id) {
            Ok(code) => {
                let _ = sender.send(Event::Code(code.clone()));
                match ascode_auth::poll_device_token(&client_id, &code) {
                    Ok(token) => {
                        let _ = sender.send(Event::Token(token));
                    }
                    Err(error) => {
                        let _ = sender.send(Event::Failed(error.to_string()));
                    }
                }
            }
            Err(error) => {
                let _ = sender.send(Event::Failed(error.to_string()));
            }
        });
        self.receiver = Some(receiver);
        self.busy = true;
        self.error = None;
    }

    /// Start the loopback flow, opening the browser when the listener is up.
    pub fn start_loopback(&mut self) {
        let Some(client_id) = ascode_auth::client_id(Some(&self.client_id)) else {
            self.error = Some("No OAuth client id configured.".into());
            return;
        };
        let secret = self.client_secret.trim().to_string();
        let secret = if secret.is_empty() {
            None
        } else {
            Some(secret)
        };
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = ascode_auth::loopback_flow(&client_id, secret.as_deref(), |url| {
                let _ = sender.send(Event::Code(DeviceCode {
                    device_code: String::new(),
                    user_code: String::new(),
                    verification_uri: url.to_string(),
                    interval: 0,
                    expires_in: 600,
                }));
            });
            match result {
                Ok(token) => {
                    let _ = sender.send(Event::Token(token));
                }
                Err(error) => {
                    let _ = sender.send(Event::Failed(error.to_string()));
                }
            }
        });
        self.receiver = Some(receiver);
        self.busy = true;
        self.loopback_running = true;
        self.device = None;
        self.error = None;
    }

    /// Sign in with a pasted personal access token.
    pub fn start_token_sign_in(&mut self) {
        let token = self.pat.trim().to_string();
        if token.is_empty() {
            self.error = Some("Paste a token first, or use Sign in with a code.".into());
            return;
        }
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || match ascode_auth::fetch_account(&token) {
            Ok(_) => {
                let _ = sender.send(Event::Token(token));
            }
            Err(error) => {
                let _ = sender.send(Event::Failed(error.to_string()));
            }
        });
        self.receiver = Some(receiver);
        self.busy = true;
        self.device = None;
        self.loopback_running = false;
        self.error = None;
    }

    /// Poll the sign-in thread. Returns a completed credential when one lands.
    pub fn poll(&mut self) -> Option<Result<Credential, String>> {
        let receiver = self.receiver.as_ref()?;
        let mut outcome = None;
        loop {
            match receiver.try_recv() {
                Ok(Event::Code(code)) => {
                    if self.loopback_running {
                        let opened = crate::open_url(&code.verification_uri);
                        if !opened {
                            self.error = Some(format!(
                                "Open this URL to continue: {}",
                                code.verification_uri
                            ));
                        }
                    }
                    self.device = Some(code);
                    // The device flow is the only one that shows a code.
                    if self
                        .device
                        .as_ref()
                        .is_some_and(|code| code.user_code.is_empty())
                    {
                        self.device = None;
                    }
                }
                Ok(Event::Token(token)) => {
                    let method = if self.loopback_running {
                        "loopback"
                    } else if self.device.is_some() {
                        "device"
                    } else {
                        "token"
                    };
                    match ascode_auth::sign_in_with_token(&self.store, &token, method) {
                        Ok(credential) => outcome = Some(Ok(credential)),
                        Err(error) => outcome = Some(Err(error.to_string())),
                    }
                    break;
                }
                Ok(Event::Failed(error)) => {
                    outcome = Some(Err(error));
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }
        if let Some(result) = &outcome {
            self.busy = false;
            self.loopback_running = false;
            self.receiver = None;
            self.device = None;
            match result {
                Ok(credential) => {
                    self.credential = Some(credential.clone());
                    self.just_signed_in = true;
                }
                Err(error) => self.error = Some(error.clone()),
            }
        }
        outcome
    }

    /// The dialog, when open.
    pub fn show(&mut self, ctx: &egui::Context, colors: &crate::Colors) -> Action {
        if self.just_signed_in {
            self.just_signed_in = false;
            if let Some(credential) = self.credential.clone() {
                return Action::SignedIn(Box::new(credential));
            }
        }
        if !self.dialog {
            return Action::None;
        }
        let mut action = Action::None;
        // The dialog was a fixed 400px wide, which overflows a phone held in
        // portrait and looks like a letterbox in landscape. Size it to the
        // window, and use two columns once there is room for them.
        let content = ctx.content_rect().width();
        let content_height = ctx.content_rect().height();
        let wide = content >= 640.0;
        let width = if wide {
            (content - 64.0).clamp(560.0, 760.0)
        } else {
            (content - 32.0).clamp(240.0, 460.0)
        };
        egui::Window::new("GitHub")
            .collapsible(false)
            .resizable(false)
            .default_width(width)
            .max_width(width + 24.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .max_height((content_height - 40.0).max(200.0))
            .show(ctx, |ui| {
                ui.set_width(width - 8.0);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if let Some(credential) = self.credential.clone() {
                            let account = credential.account.clone();
                            self.avatar.ensure(
                                ui.ctx(),
                                &account.login,
                                account.avatar_url.as_deref(),
                            );
                            let avatar_size = if wide { 84.0 } else { 64.0 };
                            if wide {
                                ui.horizontal_top(|ui| {
                                    self.avatar.show(ui, avatar_size, colors);
                                    ui.add_space(14.0);
                                    ui.vertical(|ui| {
                                        identity(ui, &account, colors);
                                        ui.add_space(6.0);
                                        profile_stats(ui, &account, colors);
                                        ui.add_space(6.0);
                                        bio(ui, &account, colors);
                                    });
                                });
                            } else {
                                ui.vertical_centered(|ui| {
                                    self.avatar.show(ui, avatar_size, colors);
                                });
                                ui.add_space(6.0);
                                identity(ui, &account, colors);
                                ui.add_space(6.0);
                                profile_stats(ui, &account, colors);
                                ui.add_space(6.0);
                                bio(ui, &account, colors);
                            }

                            ui.add_space(10.0);
                            egui::Frame::NONE
                                .fill(colors.panel)
                                .corner_radius(6.0)
                                .inner_margin(8.0)
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new(method_label(&credential.method))
                                            .size(11.5)
                                            .color(colors.text),
                                    );
                                    ui.add_space(2.0);
                                    ui.label(
                                        RichText::new(if account.scopes.is_empty() {
                                            "GitHub did not report the token scopes.".to_string()
                                        } else {
                                            format!("Token scopes: {}", account.scopes.join(", "))
                                        })
                                        .size(11.0)
                                        .color(colors.muted),
                                    );
                                });
                            if self.token_visible {
                                if let Some(token) = self.token() {
                                    ui.add_space(4.0);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(token).monospace().size(11.0),
                                        )
                                        .selectable(true),
                                    );
                                }
                            }
                            ui.add_space(10.0);
                            ui.horizontal_wrapped(|ui| {
                                let profile = egui::Button::new(
                                    RichText::new("Open profile").color(Color32::WHITE),
                                )
                                .fill(colors.accent);
                                if ui.add(profile).clicked() {
                                    let url = account.html_url.clone().unwrap_or_else(|| {
                                        format!("https://github.com/{}", account.login)
                                    });
                                    crate::open_url(&url);
                                }
                                if ui
                                    .add_enabled(
                                        !self.profile_busy,
                                        egui::Button::new(if self.profile_busy {
                                            "Refreshing…"
                                        } else {
                                            "Refresh profile"
                                        }),
                                    )
                                    .on_hover_text("Re-read name, bio, repository count and avatar")
                                    .clicked()
                                {
                                    self.refresh_profile();
                                }
                                if ui
                                    .button(if self.token_visible {
                                        "Hide token"
                                    } else {
                                        "Show token"
                                    })
                                    .clicked()
                                {
                                    self.token_visible = !self.token_visible;
                                }
                                if ui.button("Sign out").clicked() {
                                    self.sign_out();
                                    action = Action::SignedOut;
                                }
                            });
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(
                                    "Source Control uses this token for HTTPS push and pull.",
                                )
                                .size(11.0)
                                .color(colors.muted),
                            );
                        } else {
                            ui.label(
                                RichText::new("Not signed in.")
                                    .size(13.0)
                                    .color(colors.text),
                            );
                            ui.add_space(4.0);
                            ui.label(
                        RichText::new(
                            "Sign in with a short code: no password, no browser needed, and it \
                             works the same on a phone. The app is already configured.",
                        )
                        .size(12.0)
                        .color(colors.muted),
                    );
                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                let device = egui::Button::new(
                                    RichText::new("Sign in with a code").color(Color32::WHITE),
                                )
                                .fill(colors.accent);
                                if ui
                                    .add_enabled(!self.busy, device)
                                    .on_hover_text(
                                        "Shows a short code; type it at github.com/login/device",
                                    )
                                    .clicked()
                                {
                                    self.start_device_flow();
                                }
                                if ui
                                    .add_enabled(
                                        !self.busy,
                                        egui::Button::new("Use this computer's browser"),
                                    )
                                    .on_hover_text(format!(
                                "Listens on {} and receives the callback. Needs the client \
                                 secret, because the code exchange is authenticated.",
                                ascode_auth::redirect_url()
                            ))
                                    .clicked()
                                {
                                    self.start_loopback();
                                }
                            });
                            if let Some(device) = &self.device {
                                ui.add_space(10.0);
                                egui::Frame::NONE
                                    .fill(colors.panel)
                                    .corner_radius(6.0)
                                    .inner_margin(10.0)
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new("Enter this code on GitHub")
                                                .size(11.5)
                                                .color(colors.muted),
                                        );
                                        ui.add_space(4.0);
                                        ui.label(
                                            RichText::new(&device.user_code)
                                                .monospace()
                                                .size(24.0)
                                                .color(colors.text),
                                        );
                                        ui.add_space(4.0);
                                        ui.horizontal(|ui| {
                                            if ui.button("Open github.com/login/device").clicked() {
                                                crate::open_url(&device.verification_uri);
                                            }
                                            if ui.small_button("Copy code").clicked() {
                                                crate::clipboard::write(&device.user_code);
                                                action = Action::Message("Code copied".into());
                                            }
                                        });
                                    });
                            }
                            ui.add_space(10.0);
                            ui.collapsing("Advanced", |ui| {
                                ui.label(RichText::new("Client id").size(11.5).color(colors.muted));
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.client_id)
                                            .hint_text(ascode_auth::DEFAULT_CLIENT_ID)
                                            .desired_width(ui.available_width() - 66.0),
                                    );
                                    if ui.small_button("Paste").clicked() {
                                        self.paste_into(Field::ClientId);
                                    }
                                });
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new("Client secret (only the browser flow needs it)")
                                        .size(11.5)
                                        .color(colors.muted),
                                );
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.client_secret)
                                            .password(true)
                                            .hint_text("optional")
                                            .desired_width(ui.available_width() - 66.0),
                                    );
                                    if ui.small_button("Paste").clicked() {
                                        self.paste_into(Field::ClientSecret);
                                    }
                                });
                                ui.label(
                            RichText::new(
                                "Held in memory for this session. Set github.clientSecret in \
                                 settings or ASCODE_GITHUB_CLIENT_SECRET to keep it.",
                            )
                            .size(10.5)
                            .color(colors.muted),
                        );
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(format!(
                                        "Callback URL: {}",
                                        ascode_auth::redirect_url()
                                    ))
                                    .size(10.5)
                                    .color(colors.muted),
                                );
                            });
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new("Or paste a personal access token")
                                    .size(11.5)
                                    .color(colors.muted),
                            );
                            // The three buttons need ~180px; on a phone the field and
                            // the buttons do not fit on one row.
                            let inline = ui.available_width() >= 360.0;
                            let field_width = if inline {
                                ui.available_width() - 186.0
                            } else {
                                ui.available_width()
                            };
                            ui.horizontal(|ui| {
                                ui.add_sized(
                                    [field_width, 26.0],
                                    egui::TextEdit::singleline(&mut self.pat)
                                        .password(!self.token_visible)
                                        .hint_text("ghp_… or github_pat_…"),
                                );
                                if inline {
                                    self.token_buttons(ui);
                                }
                            });
                            if !inline {
                                ui.horizontal(|ui| self.token_buttons(ui));
                            }
                            ui.label(
                                RichText::new(
                                    "Dots mean the field is filled. Use Paste when the keyboard \
                             cannot paste into a masked field.",
                                )
                                .size(10.5)
                                .color(colors.muted),
                            );
                            if let Some(hint) = self.paste_hint.clone() {
                                ui.label(
                                    RichText::new(hint)
                                        .size(10.5)
                                        .color(Color32::from_rgb(0xD7, 0x9B, 0x3C)),
                                );
                            }
                        }
                        if self.busy {
                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(
                                    RichText::new("Waiting for GitHub…")
                                        .size(12.0)
                                        .color(colors.muted),
                                );
                            });
                        }
                        if let Some(error) = self.error.clone() {
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new(error)
                                    .size(12.0)
                                    .color(Color32::from_rgb(0xF1, 0x4C, 0x4C)),
                            );
                        }
                        ui.add_space(8.0);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Close").clicked() {
                                self.dialog = false;
                            }
                            if let Some(account) = self.account().cloned() {
                                if chrome::icon_button(
                                    ui,
                                    icons::Icon::Github,
                                    18.0,
                                    colors.muted,
                                    colors.hover,
                                )
                                .clicked()
                                {
                                    let _ = crate::open_url(&format!(
                                        "https://github.com/{}",
                                        account.login
                                    ));
                                }
                            }
                        });
                    });
            });
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        State::new(std::env::temp_dir().join(format!("ascode-accounts-{}", std::process::id())))
    }

    #[test]
    fn configure_fills_the_shipped_client_id() {
        let mut state = state();
        assert!(state.client_id.is_empty());
        state.configure(&ascode_config::Settings::defaults());
        assert_eq!(state.client_id, ascode_auth::DEFAULT_CLIENT_ID);
    }

    #[test]
    fn configure_prefers_the_settings_value() {
        let mut settings = ascode_config::Settings::defaults();
        settings.set("github.clientId", serde_json::json!("Iv1.mine"));
        settings.set("github.clientSecret", serde_json::json!("s3cret"));
        let mut state = state();
        state.configure(&settings);
        assert_eq!(state.client_id, "Iv1.mine");
        if ascode_auth::BUILD_CLIENT_SECRET.is_none() {
            assert_eq!(state.client_secret, "s3cret");
        }
    }

    #[test]
    fn configure_never_overwrites_a_typed_value() {
        let mut state = state();
        state.client_id = "typed".into();
        state.configure(&ascode_config::Settings::defaults());
        assert_eq!(state.client_id, "typed");
    }
}
