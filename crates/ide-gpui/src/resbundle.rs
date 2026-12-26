//! New › Resource Bundle: `<base name>.properties` and one `<base name>_<locale>.properties` per locale, made together.

use crate::prompt::Level;
use crate::theme;
use crate::workspace::Workspace;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _, WindowExt as _};
use gpui_kit::*;
use ide_core::IdeResult;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

actions!(resource_bundle, [NewResourceBundle]);

const XML_BODY: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
     <!DOCTYPE properties SYSTEM \"http://java.sun.com/dtd/properties.dtd\">\n<properties>\n</properties>\n";

/// The two-letter languages of ISO 639-1 and the three-letter ones that translations are common in.
const LANGUAGES: &str = "aa ab ae af ak am an ar as av ay az ba be bg bi bm bn bo br bs ca ce ch co cr cs cu cv cy da \
     de dv dz ee el en eo es et eu fa ff fi fj fo fr fy ga gd gl gn gu gv ha he hi ho hr ht hu hy hz ia id ie ig ii \
     ik in io is it iu iw ja ji jv ka kg ki kj kk kl km kn ko kr ks ku kv kw ky la lb lg li ln lo lt lu lv mg mh mi \
     mk ml mn mr ms mt my na nb nd ne ng nl nn no nr nv ny oc oj om or os pa pi pl ps pt qu rm rn ro ru rw sa sc sd \
     se sg si sk sl sm sn so sq sr ss st su sv sw ta te tg th ti tk tl tn to tr ts tt tw ty ug uk ur uz ve vi vo wa \
     wo xh yi yo za zh zu ast ceb chr ckb dsb fil gsw haw hsb kab kok mai mni nds sah sat smn tzm yue";

/// `locale` as Java spells it in a file name (`pt-br` → `pt_BR`), none when it is not a locale. The parts are what
/// `ResourceBundle.Control.toBundleName` appends: language, script, country, then variants (`de__POSIX` without a
/// country).
pub fn locale_suffix(locale: &str) -> Option<String> {
    let parts: Vec<&str> = locale.split(['-', '_']).collect();
    let letters = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphabetic());
    let word = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric());
    let (language, mut rest) = parts.split_first()?;
    if !letters(language) || !(2..=3).contains(&language.len()) {
        return None;
    }
    let mut suffix = language.to_lowercase();
    if let [script, more @ ..] = rest
        && script.len() == 4
        && letters(script)
    {
        suffix += &format!("_{}{}", script[..1].to_uppercase(), script[1..].to_lowercase());
        rest = more;
    }
    match rest {
        [] => {}
        ["", variant] if variant.len() >= 5 && word(variant) && locale.contains("__") => {
            suffix += &format!("__{variant}");
        }
        [country, variants @ ..]
            if (country.len() == 2 && letters(country)
                || country.len() == 3 && country.chars().all(|c| c.is_ascii_digit()))
                && variants.iter().all(|v| word(v)) =>
        {
            suffix += &format!("_{}", country.to_uppercase());
            for variant in variants {
                suffix += &format!("_{variant}");
            }
        }
        _ => return None,
    }
    Some(suffix)
}

fn entries(input: &str) -> impl Iterator<Item = &str> {
    input.split(|c: char| c == ',' || c.is_whitespace()).filter(|e| !e.is_empty())
}

/// The locales in `input`, each once, and the entries that are not locales.
pub fn parse_locales(input: &str) -> (Vec<String>, Vec<String>) {
    let (mut locales, mut invalid) = (Vec::new(), Vec::new());
    for entry in entries(input) {
        match locale_suffix(entry) {
            Some(suffix) if locales.contains(&suffix) => {}
            Some(suffix) => locales.push(suffix),
            None => invalid.push(entry.to_owned()),
        }
    }
    (locales, invalid)
}

/// `input` with `locale` taken out, or added when it isn't there.
fn toggled(input: &str, locale: &str) -> String {
    let all: Vec<_> = entries(input).collect();
    let mut rest: Vec<_> = all.iter().copied().filter(|e| locale_suffix(e).as_deref() != Some(locale)).collect();
    if rest.len() == all.len() {
        rest.push(locale);
    }
    rest.join(", ")
}

/// The files of the bundle `input` (a base name, possibly with folders) in `dir`: the default one, then one per
/// locale. None when it is not a name.
pub fn plan(dir: &Path, input: &str, locales: &[String], xml: bool) -> Option<Vec<PathBuf>> {
    use crate::newfile::{Kind, Needs, Style, Template};
    let extension = if xml { "xml" } else { "properties" };
    let kind = Kind { label: "", body: "", extension: None };
    // Not a JVM template: a dot in the name isn't a package (`app.messages`).
    let template = Template { name: "", extension, style: Style::AsIs, needs: Needs::Anywhere, kinds: &[] };
    let (folders, name, file) = crate::newfile::plan(&template, &kind, input)?;
    let dir = folders.iter().fold(dir.to_path_buf(), |p, s| p.join(s));
    let mut files = vec![dir.join(file)];
    files.extend(locales.iter().map(|locale| dir.join(format!("{name}_{locale}.{extension}"))));
    Some(files)
}

/// The locales of the bundles among `paths`: a suffix counts when the file without it, or without its last parts,
/// exists.
pub fn bundle_locales(paths: &[String]) -> Vec<String> {
    let stems: BTreeSet<&str> = paths.iter().filter_map(|p| p.strip_suffix(".properties")).collect();
    let mut found = BTreeSet::new();
    for stem in &stems {
        let start = stem.rfind('/').map_or(0, |i| i + 1);
        let suffix = stem.match_indices('_').filter(|(at, _)| *at > start).find_map(|(at, _)| {
            let suffix = &stem[at + 1..];
            let language = suffix.split('_').next().unwrap_or("");
            let known = LANGUAGES.split_whitespace().any(|l| l == language);
            (stems.contains(&stem[..at]) && known && locale_suffix(suffix).as_deref() == Some(suffix)).then_some(suffix)
        });
        found.extend(suffix.map(str::to_owned));
    }
    found.into_iter().collect()
}

/// Makes the files of `plan` that do not exist; those it made before a failure stay, and it tells them.
async fn create(host: &ide_host::Host, window: &str, plan: Vec<PathBuf>, xml: bool) -> (Vec<PathBuf>, IdeResult<()>) {
    let mut created = Vec::new();
    let body = if xml { XML_BODY } else { "" };
    for path in plan {
        if ide_host::ops::fs::fs_entry_kind(host, path.clone()).await.is_ok() {
            continue;
        }
        let bytes = ide_core::IpcBytes(body.as_bytes().to_vec());
        if let Err(e) = ide_host::ops::fs::fs_create_file_bytes(host, window, path.clone(), bytes).await {
            return (created, Err(e));
        }
        created.push(path);
    }
    (created, Ok(()))
}

pub struct ResourceBundleDialog {
    ws: WeakEntity<Workspace>,
    dir: PathBuf,
    root: PathBuf,
    pub name: Entity<InputState>,
    pub locales: Entity<InputState>,
    pub xml: bool,
    /// The locales that other bundles of the project have.
    pub known: Vec<String>,
    /// The files to be made, and whether each exists.
    pub files: Vec<(PathBuf, bool)>,
    pub error: Option<String>,
    busy: bool,
    _subscriptions: Vec<Subscription>,
}

impl ResourceBundleDialog {
    fn new(
        ws: &Workspace,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
        me: WeakEntity<Workspace>,
    ) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx));
        let example = crate::locale::text("For example: en, de, pt_BR");
        let locales = cx.new(|cx| InputState::new(window, cx).placeholder(example));
        let subscriptions = [&name, &locales]
            .map(|input| {
                cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => this.refresh(cx),
                    InputEvent::PressEnter { .. } => this.submit(window, cx),
                    _ => {}
                })
            })
            .into();
        let found = ws.backend().call(cx, |host, w| async move {
            ide_host::ops::nav::find_files(&host, &w, ".properties".into(), 10_000).await
        });
        cx.spawn(async move |this, cx| {
            let paths: Vec<_> = found.await.unwrap_or_default().into_iter().map(|f| f.rel_path).collect();
            this.update(cx, |this, cx| {
                this.known = bundle_locales(&paths);
                cx.notify();
            })
            .ok();
        })
        .detach();
        Self {
            ws: me,
            root: ws.project().map_or_else(|| dir.clone(), |p| p.root.clone()),
            dir,
            name,
            locales,
            xml: false,
            known: Vec::new(),
            files: Vec::new(),
            error: None,
            busy: false,
            _subscriptions: subscriptions,
        }
    }

    fn plan(&self, cx: &App) -> Option<Vec<PathBuf>> {
        let (locales, _) = parse_locales(&self.locales.read(cx).value());
        plan(&self.dir, &self.name.read(cx).value(), &locales, self.xml)
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.files =
            self.plan(cx).unwrap_or_default().into_iter().map(|p| (p.exists(), p)).map(|(e, p)| (p, e)).collect();
        cx.notify();
    }

    pub fn toggle(&mut self, locale: &str, window: &mut Window, cx: &mut Context<Self>) {
        let value = toggled(&self.locales.read(cx).value(), locale);
        self.locales.update(cx, |input, cx| input.set_value(value, window, cx));
        self.refresh(cx);
    }

    pub fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.refresh(cx);
        let (_, invalid) = parse_locales(&self.locales.read(cx).value());
        let plan = self.plan(cx);
        self.error = if self.name.read(cx).value().trim().is_empty() {
            Some(crate::locale::text("Enter a name").to_string())
        } else if plan.is_none() {
            Some(crate::locale::text("Not a valid file name").to_string())
        } else if !invalid.is_empty() {
            Some(crate::locale::message("Not a locale: {entries}", "entries", &invalid.join(", ")))
        } else if self.files.iter().all(|(_, exists)| *exists) {
            Some(crate::locale::text("All files of this resource bundle already exist").to_string())
        } else {
            None
        };
        cx.notify();
        let Some(plan) = plan.filter(|_| self.error.is_none()) else { return };
        let Ok(backend) = self.ws.read_with(cx, |ws, _| ws.backend().clone()) else { return };
        self.busy = true;
        let xml = self.xml;
        let task = backend.call(cx, move |host, w| async move { Ok(create(&host, &w, plan, xml).await) });
        let ws = self.ws.clone();
        cx.spawn_in(window, async move |this, cx| {
            let (created, result) = task.await.unwrap_or_else(|e| (Vec::new(), Err(e)));
            let done = result.is_ok();
            ws.update_in(cx, |ws, window, cx| {
                if !created.is_empty() {
                    ws.show_created(created.clone(), window, cx);
                }
                if done && this.upgrade().is_some() {
                    window.close_dialog(cx);
                }
                if let (Err(e), None) = (&result, this.upgrade()) {
                    ws.notify(Level::Error, e.message.clone(), cx);
                }
            })
            .ok();
            this.update(cx, |this, cx| {
                this.busy = false;
                this.refresh(cx);
                this.error = result.err().map(|e| e.message);
            })
            .ok();
        })
        .detach();
    }
}

impl Render for ResourceBundleDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let field = |label: &'static str, input: &Entity<InputState>| {
            div().flex().flex_col().gap_1().child(crate::locale::text(label)).child(Input::new(input))
        };
        let chosen = parse_locales(&self.locales.read(cx).value()).0;
        let known = (!self.known.is_empty()).then(|| {
            let chips = self.known.iter().map(|locale| {
                let name = locale.clone();
                Button::new(SharedString::from(format!("bundle-locale-{locale}")))
                    .small()
                    .selected(chosen.contains(locale))
                    .label(locale.clone())
                    .on_click(cx.listener(move |this, _, window, cx| this.toggle(&name, window, cx)))
            });
            let label = div().text_color(p.fg_muted).child(crate::locale::text("Project locales"));
            div().flex().flex_row().flex_wrap().items_center().gap_1().child(label).children(chips)
        });
        let files = self.files.iter().map(|(path, exists)| {
            let rel = path.strip_prefix(&self.root).unwrap_or(path).display().to_string();
            div().child(if *exists { crate::locale::message("{path} (already exists)", "path", &rel) } else { rel })
        });
        let below = match &self.error {
            Some(error) => div().debug_selector(|| "bundle-error".into()).text_color(p.danger).child(error.clone()),
            None => div()
                .debug_selector(|| "bundle-files".into())
                .text_size(theme::metrics::fs_small())
                .text_color(p.fg_muted)
                .children(files),
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(field("Base name", &self.name))
            .child(field("Locales, separated by commas", &self.locales))
            .children(known)
            .child(
                Checkbox::new("bundle-xml")
                    .label(crate::locale::text("Use XML-based properties files"))
                    .checked(self.xml)
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        this.xml = *on;
                        this.refresh(cx);
                    })),
            )
            .child(below)
    }
}

/// Opens the dialog for a bundle in `dir`.
pub fn open(
    ws: &mut Workspace,
    dir: PathBuf,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Entity<ResourceBundleDialog> {
    let me = cx.weak_entity();
    let dialog = cx.new(|cx| ResourceBundleDialog::new(ws, dir, window, cx, me));
    let (name, shown) = (dialog.read(cx).name.clone(), dialog.clone());
    window.open_dialog(cx, move |d, _, cx| {
        let (create, busy) = (shown.clone(), shown.read(cx).busy);
        // Enter in a field makes the files; it must not confirm and close the dialog.
        d.title(crate::locale::text("Create Resource Bundle")).on_ok(|_, _, _| false).child(shown.clone()).footer(
            DialogFooter::new()
                .child(
                    Button::new("bundle-cancel")
                        .label(crate::locale::text("Cancel"))
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                )
                .child(
                    Button::new("bundle-create")
                        .primary()
                        .disabled(busy)
                        .label(crate::locale::text("Create"))
                        .on_click(move |_, window, cx| create.update(cx, |d, cx| d.submit(window, cx))),
                ),
        )
    });
    // After open_dialog has noted where the focus was, so that it returns there when the dialog closes.
    window.defer(cx, move |window, cx| name.update(cx, |n, cx| n.focus(window, cx)));
    dialog
}

#[cfg(test)]
mod tests {
    use super::{bundle_locales, locale_suffix, parse_locales, plan, toggled};
    use std::path::Path;

    #[test]
    fn locales_are_spelled_as_java_does() {
        for (input, suffix) in [
            ("en", "en"),
            ("EN", "en"),
            ("pt-br", "pt_BR"),
            ("es_419", "es_419"),
            ("zh_hans", "zh_Hans"),
            ("zh-HANS-cn", "zh_Hans_CN"),
            ("en_US_POSIX", "en_US_POSIX"),
            ("fil", "fil"),
            ("de__POSIX", "de__POSIX"),
        ] {
            assert_eq!(locale_suffix(input).as_deref(), Some(suffix), "{input}");
        }
        for input in ["", "e", "english", "en_", "_en", "en__US", "en_USA", "en US", "en/US", "../en", "de.properties"]
        {
            assert_eq!(locale_suffix(input), None, "{input}");
        }
        let (locales, invalid) = parse_locales(" de, pt-BR,,de pt_br\tEnglish ,");
        assert_eq!((locales, invalid), (vec!["de".into(), "pt_BR".into()], vec!["English".into()]));
        assert_eq!(toggled("de, pt-br", "pt_BR"), "de");
        assert_eq!(toggled("de", "fr"), "de, fr");
    }

    #[test]
    fn the_locales_of_the_project_come_from_files_that_belong_to_a_bundle() {
        let paths = [
            "p/messages.properties",
            "p/messages_de.properties",
            "p/messages_zh.properties",
            "p/messages_zh_Hans_CN.properties",
            "p/my_app.properties",
            "p/my_app_fr.properties",
            // No bundle beside them, not a locale, not a properties file, not a language.
            "p/other_it.properties",
            "q/messages_ja.properties",
            "p/messages_backup.properties",
            "p/messages_ko.txt",
            "p/messages_dev.properties",
        ]
        .map(str::to_owned);
        assert_eq!(bundle_locales(&paths), ["de", "fr", "zh", "zh_Hans_CN"]);
    }

    #[test]
    fn a_bundle_is_its_default_file_and_one_per_locale() {
        let files = |input: &str, locales: &[&str], xml: bool| {
            let locales: Vec<_> = locales.iter().map(|l| l.to_string()).collect();
            let files = plan(Path::new("/p"), input, &locales, xml)?;
            Some(files.iter().map(|f| f.to_string_lossy().replace('\\', "/")).collect::<Vec<_>>())
        };
        let expected = ["/p/messages.properties", "/p/messages_de.properties", "/p/messages_pt_BR.properties"];
        assert_eq!(files("messages", &["de", "pt_BR"], false).unwrap(), expected);
        let expected = ["/p/i18n/app.messages.properties", "/p/i18n/app.messages_de.properties"];
        assert_eq!(files("i18n/app.messages.properties", &["de"], false).unwrap(), expected);
        assert_eq!(files("messages.xml", &[], true).unwrap(), ["/p/messages.xml"]);
        for name in ["", "  ", "/", "../messages", "a:b", "what?"] {
            assert_eq!(files(name, &[], false), None, "{name}");
        }
    }
}
