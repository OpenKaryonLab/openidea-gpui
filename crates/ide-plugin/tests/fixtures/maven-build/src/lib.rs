use openidea_plugin::{Error, Event, Invocation, MavenRunRequest, NotificationLevel, Plugin, host, register_plugin};

#[derive(Default)]
struct MavenBuild;

fn say(text: &str) {
    host::notify(NotificationLevel::Info, text, "");
}

impl Plugin for MavenBuild {
    fn run_command(&mut self, id: &str, ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error> {
        let validate = |save_configuration| MavenRunRequest {
            pom: arg.unwrap_or("pom.xml").into(),
            goals: vec!["validate".into()],
            debug: false,
            name: Some("Validate from the plugin".into()),
            save_configuration,
        };
        match id {
            "modules" => {
                let project = ctx.project().ok_or(Error::NotFound("project".into()))?;
                let modules: Vec<String> = project.maven_projects()?.into_iter().map(|m| m.pom).collect();
                let needs = project.maven_dependencies("app/pom.xml")?;
                let needs: Vec<String> = needs.into_iter().map(|d| format!("{}:{}", d.artifact, d.scope)).collect();
                say(&format!("modules {} needs {}", modules.join(" "), needs.join(" ")));
            }
            "reload" => host::reload_maven()?,
            "run" => host::run_maven(&validate(false))?,
            "save" => {
                host::run_maven(&validate(true))?;
                say("saved");
            }
            _ => return Err(Error::NotFound(id.into())),
        }
        Ok(None)
    }

    fn handle_events(&mut self, events: &[Event], _ctx: &Invocation) {
        for event in events {
            if let Event::Other { kind, data } = event {
                say(&format!("{kind} {data}"));
            }
        }
    }
}

register_plugin!(MavenBuild);
