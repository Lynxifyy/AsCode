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
    SignedIn(Credential),
    SignedOut,
    Message(String),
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
        }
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
                return Action::SignedIn(credential);
            }
        }
        if !self.dialog {
            return Action::None;
        }
        let mut action = Action::None;
        // The dialog was a fixed 400px wide, which overflows a phone held in
        // portrait; keep it inside the window minus a margin.
        let width = (ctx.content_rect().width() - 48.0).clamp(240.0, 400.0);
        egui::Window::new("GitHub")
            .collapsible(false)
            .resizable(false)
            .default_width(width)
            .max_width(width + 24.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_width(width - 8.0);
                if let Some(account) = self.account().cloned() {
                    ui.horizontal(|ui| {
                        let (rect, _) =
                            ui.allocate_exact_size(egui::Vec2::splat(28.0), egui::Sense::hover());
                        icons::paint(ui.painter(), rect, icons::Icon::Github, colors.accent, 1.3);
                        ui.add_space(4.0);
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new(&account.login)
                                    .size(15.0)
                                    .color(colors.text)
                                    .strong(),
                            );
                            let scopes = if account.scopes.is_empty() {
                                "token".to_string()
                            } else {
                                account.scopes.join(", ")
                            };
                            ui.label(RichText::new(scopes).size(11.5).color(colors.muted));
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Sign out").clicked() {
                                self.sign_out();
                                action = Action::SignedOut;
                            }
                        });
                    });
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("Source Control uses this token for HTTPS push and pull.")
                            .size(11.5)
                            .color(colors.muted),
                    );
                    if self.token_visible {
                        if let Some(token) = self.token() {
                            ui.add(
                                egui::Label::new(RichText::new(token).monospace().size(11.0))
                                    .selectable(true),
                            );
                        }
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
                            .on_hover_text("Shows a short code; type it at github.com/login/device")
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
                            RichText::new(format!("Callback URL: {}", ascode_auth::redirect_url()))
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
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            [ui.available_width() - 132.0, 26.0],
                            egui::TextEdit::singleline(&mut self.pat)
                                .password(!self.token_visible)
                                .hint_text("ghp_… or github_pat_…"),
                        );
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
                    });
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
                            let _ =
                                crate::open_url(&format!("https://github.com/{}", account.login));
                        }
                    }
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
