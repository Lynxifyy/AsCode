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

pub struct State {
    store: TokenStore,
    pub credential: Option<Credential>,
    pub client_id: String,
    pub pat: String,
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
            pat: String::new(),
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
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = ascode_auth::loopback_flow(&client_id, None, |url| {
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
            self.error = Some("Paste a token first.".into());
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
                        let opened = ascode_auth::open_browser(&code.verification_uri);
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
        egui::Window::new("GitHub")
            .collapsible(false)
            .resizable(false)
            .default_width(420.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_width(400.0);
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
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            "Create a GitHub OAuth app (or GitHub App) with the callback below, \
                             then paste its client id here. The device flow needs no callback at \
                             all, which is what makes it work on a phone.",
                        )
                        .size(12.0)
                        .color(colors.muted),
                    );
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Callback URL").size(11.5).color(colors.muted));
                        let url = ascode_auth::redirect_url();
                        ui.add(
                            egui::Label::new(RichText::new(&url).monospace().size(11.5))
                                .selectable(true),
                        );
                        if ui.small_button("Copy").clicked() {
                            ctx.copy_text(url);
                            action = Action::Message("Callback URL copied".into());
                        }
                    });
                    ui.add_space(8.0);
                    ui.label(RichText::new("Client id").size(11.5).color(colors.muted));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.client_id)
                            .hint_text("Iv1.0123456789abcdef")
                            .desired_width(f32::INFINITY),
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
                                "Listens on {} and receives the callback",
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
                                if ui
                                    .button(format!("Open {}", device.verification_uri))
                                    .clicked()
                                {
                                    ascode_auth::open_browser(&device.verification_uri);
                                }
                            });
                    }
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new("Or paste a personal access token")
                            .size(11.5)
                            .color(colors.muted),
                    );
                    ui.horizontal(|ui| {
                        let field = ui.add_sized(
                            [ui.available_width() - 76.0, 26.0],
                            egui::TextEdit::singleline(&mut self.pat)
                                .password(true)
                                .hint_text("ghp_…"),
                        );
                        let _ = field;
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
                            let _ = ascode_auth::open_browser(&format!(
                                "https://github.com/{}",
                                account.login
                            ));
                        }
                    }
                });
            });
        action
    }
}
