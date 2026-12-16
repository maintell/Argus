//! Service actions that need a dialog: writing the start type of a packaged
//! service to the registry once the Service Control Manager refused it, and
//! stopping or restarting a service that other running services depend on.
use super::*;

impl Desktop {
    /// Stops or restarts a service. Windows refuses to stop a service while
    /// other running services depend on it, so they are named before the
    /// operation: confirmed, they stop first, and a restart starts them again
    /// once the service runs.
    pub(in crate::frontend) fn control_service(
        &mut self,
        name: String,
        action: argus_core::services::ServiceAction,
        display: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use argus_core::services::ServiceAction;
        let dependents = match action {
            ServiceAction::Start => Vec::new(),
            ServiceAction::Stop | ServiceAction::Restart => {
                crate::commands::service_dependents(self.host.app(), &name)
            }
        };
        if dependents.is_empty() {
            let (command, meta) =
                crate::app_command::UiCommand::ControlService { name, action, display }
                    .into_request();
            self.request(command, None, meta, window, cx);
            return;
        }
        let args = json!({
            "name": name,
            "title": display.unwrap_or_default(),
            "action": action,
            "dependents": dependents
                .iter()
                .map(|dependent| dependent.display_name.clone())
                .collect::<Vec<_>>(),
        });
        self.open_dialog("serviceDependents", args, window, cx);
    }

    /// Asks before writing the refused `set_service_start_type` request's
    /// start type to the service's registry key.
    pub(super) fn offer_registry_start_type(
        &mut self,
        name: String,
        start_type: argus_core::services::StartType,
        display: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let display_label = display
            .as_deref()
            .filter(|d| !d.is_empty())
            .unwrap_or(&name)
            .to_owned();
        let display_meta = Some(display_label.clone());
        let start_key = match start_type {
            argus_core::services::StartType::Auto => "auto",
            argus_core::services::StartType::AutoDelayed => "autoDelayed",
            argus_core::services::StartType::Manual => "manual",
            argus_core::services::StartType::Disabled => "disabled",
        };
        let chosen = label(&format!("services.startType.{start_key}"));
        self.ask(
            label("services.packaged.title"),
            argus_core::i18n::format(
                "services.packaged.body",
                &[
                    ("name", &display_label as &dyn std::fmt::Display),
                    ("type", &chosen as &dyn std::fmt::Display),
                ],
            ),
            label("services.packaged.confirm"),
            false,
            move |this, window, cx| {
                this.request(
                    crate::app_command::AppCommand::SetServiceStartTypeRegistry {
                        name: name.clone(),
                        start_type,
                    },
                    None,
                    crate::app_command::RequestMeta {
                        display: display_meta.clone(),
                        ..Default::default()
                    },
                    window,
                    cx,
                );
            },
            window,
            cx,
        );
    }
}
