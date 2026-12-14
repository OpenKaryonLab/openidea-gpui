//! Platform and template selection before the normal generator options.
use super::*;

impl NewProjectDialog {
    pub(super) fn xcode_templates(&self, cx: &mut Context<Self>) -> Div {
        let p = *theme::palette(cx);
        let current = &self.values["platform"];
        let platforms = self.generator().platforms.iter().map(|platform| {
            let id = platform.clone();
            let selector = format!("np-platform-{platform}");
            let label = match platform.as_str() {
                "ios" => "iOS",
                "macos" => "macOS",
                _ => "Multiplatform",
            };
            Button::new(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .small()
                .label(label)
                .when(current == platform, |b| b.primary())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.values.insert("platform".into(), id.clone());
                    cx.notify();
                }))
        });
        let templates =
            self.generators.iter().enumerate().filter(|(_, g)| g.platforms.contains(current)).map(|(i, g)| {
                let platform = current.clone();
                let selector = format!("np-template-{}", g.id);
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_color(p.fg_secondary).child(g.section.clone()))
                    .child(
                        Button::new(SharedString::from(selector.clone()))
                            .debug_selector(move || selector.clone())
                            .label(g.name.clone())
                            .when(i == self.selected, |b| b.primary())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if this.selected != i {
                                    this.select(i, window, cx);
                                    this.values.insert("platform".into(), platform.clone());
                                }
                                cx.notify();
                            })),
                    )
                    .child(div().text_color(p.fg_muted).child(g.description.clone()))
            });
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child("Choose a template for your new Xcode project")
            .child(div().flex().gap_1().children(platforms))
            .children(templates)
    }

    pub(super) fn xcode_footer(
        &self,
        cancel: AnyElement,
        create: AnyElement,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if self.choosing_xcode {
            let next = Button::new("np-xcode-next")
                .debug_selector(|| "np-xcode-next".into())
                .small()
                .primary()
                .label("Next")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.choosing_xcode = false;
                    this.name.update(cx, |input, cx| input.focus(window, cx));
                    cx.notify();
                }));
            vec![cancel, next.into_any_element()]
        } else {
            let back = Button::new("np-xcode-back")
                .debug_selector(|| "np-xcode-back".into())
                .small()
                .label("Back")
                .disabled(self.running)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.choosing_xcode = true;
                    cx.notify();
                }));
            vec![cancel, back.into_any_element(), create]
        }
    }
}
