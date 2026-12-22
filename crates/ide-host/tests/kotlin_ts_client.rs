//! Code › Generate TypeScript Client through the host: the handler and its DTOs come from the project's Kotlin
//! files, the client is appended to a new or an existing `.ts` file without replacing anything, and what cannot
//! be typed or collides is refused.

mod common;

use ide_core::Pos;
use ide_host::{Host, ops};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const WINDOW: &str = "main";

const CONTROLLER: &str = r#"package shop.web

import shop.model.NewItem
import shop.model.Order
import org.springframework.web.bind.annotation.*

@RestController
@RequestMapping("/api/orders")
class OrderController(private val orders: OrderService) {
    @PostMapping("/{id}/items")
    suspend fun addItem(
        @PathVariable id: Long,
        @RequestParam(required = false) dryRun: Boolean?,
        @RequestBody item: NewItem,
        request: HttpServletRequest,
    ): ResponseEntity<Order> = orders.add(id, item)

    @GetMapping("/stream")
    fun stream(): Flow<Order> = orders.stream()
}
"#;

const MODEL: &str = r#"package shop.model

enum class Status { OPEN, PAID }

data class NewItem(val sku: String, val qty: Int = 1)

data class Order(val id: Long, val status: Status, val items: List<NewItem>)
"#;

fn line_of(text: &str, needle: &str) -> u32 {
    text.lines().position(|l| l.contains(needle)).unwrap() as u32
}

fn write(root: &Path, name: &str, text: &str) -> PathBuf {
    let path = root.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    path
}

async fn open(base: &Path) -> (Arc<Host>, PathBuf, PathBuf) {
    let root = base.join("shop");
    let controller = write(&root, "src/main/kotlin/shop/web/OrderController.kt", CONTROLLER);
    write(&root, "src/main/kotlin/shop/model/Models.kt", MODEL);
    write(&root, "build.gradle.kts", "plugins { kotlin(\"jvm\") }\n");
    write(&root, "build/generated/Ignored.kt", "package shop.model\ndata class NewItem(val other: Int)\n");
    let host = Arc::new(Host::new(common::host_config(&base.join("app"))));
    host.trust.decide(&root, true, false).unwrap();
    host.open_project(WINDOW, &root).unwrap();
    (host, root, controller)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_client_is_appended_to_a_new_and_then_refused_for_the_same_file() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let (host, root, controller) = open(&base).await;

    let at = Pos::new(line_of(CONTROLLER, "fun addItem"), 8);
    let preview = ops::syntax::syntax_kotlin_ts_client(&host, WINDOW, controller.clone(), at, None).await.unwrap();
    assert!(preview.client.problems.is_empty(), "{:?}", preview.client.problems);
    assert_eq!(preview.client.route, "POST /api/orders/{id}/items");
    assert!(preview.client.function.contains("path: `/api/orders/${encodeURIComponent(String(id))}/items`"));
    let names: Vec<_> = preview.client.interfaces.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, ["NewItem", "Status", "Order"]);
    assert!(preview.items.iter().all(|i| i.state == ide_language::TsItemState::New));

    let flow = Pos::new(line_of(CONTROLLER, "fun stream"), 8);
    let preview_flow =
        ops::syntax::syntax_kotlin_ts_client(&host, WINDOW, controller.clone(), flow, None).await.unwrap();
    assert!(preview_flow.client.problems.iter().any(|p| p.contains("Flow")), "{:?}", preview_flow.client.problems);

    let header = Pos::new(line_of(CONTROLLER, "class OrderController"), 2);
    let refused =
        ops::syntax::syntax_kotlin_ts_client(&host, WINDOW, controller.clone(), header, None).await.unwrap_err();
    assert!(refused.message.contains("not in a function"), "{}", refused.message);

    let include: Vec<String> = preview.items.iter().map(|i| i.name.clone()).collect();
    let edit = ops::syntax::syntax_kotlin_ts_insert(
        &host,
        WINDOW,
        preview.client.clone(),
        PathBuf::from("src/api/orders.ts"),
        include.clone(),
    )
    .await
    .unwrap();
    ops::lsp::apply_workspace_edit(&host, WINDOW, edit).await.unwrap();
    ops::doc::doc_save_all(&host, WINDOW).await.unwrap();
    let on_disk = std::fs::read_to_string(root.join("src/api/orders.ts")).unwrap();
    // A new file gets the system's line ending, CRLF on Windows.
    let written = on_disk.replace("\r\n", "\n");
    assert!(written.starts_with("export interface Transport {"), "{written}");
    assert!(written.contains("export interface NewItem {\n  sku: string;\n  qty: number;\n}"), "{written}");
    assert!(written.contains("export async function addItem(transport: Transport, id: number, item: NewItem"));

    let again = ops::syntax::syntax_kotlin_ts_client(&host, WINDOW, controller, at, Some("src/api/orders.ts".into()))
        .await
        .unwrap();
    assert!(
        again.items.iter().any(|i| matches!(&i.state, ide_language::TsItemState::Conflict(m) if m.contains("addItem")))
    );
    let error =
        ops::syntax::syntax_kotlin_ts_insert(&host, WINDOW, preview.client, "src/api/orders.ts".into(), include)
            .await
            .unwrap_err();
    assert!(error.message.contains("addItem"), "{}", error.message);
    assert_eq!(std::fs::read_to_string(root.join("src/api/orders.ts")).unwrap(), on_disk, "nothing is replaced");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_existing_file_keeps_its_text_and_reuses_what_is_identical() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let (host, root, controller) = open(&base).await;
    let before =
        "import { fetchJson } from \"./http\";\n\nexport interface NewItem {\n  sku: string;\n  qty: number;\n}\n";
    let file = write(&root, "src/api/orders.ts", before);

    let at = Pos::new(line_of(CONTROLLER, "fun addItem"), 8);
    let preview =
        ops::syntax::syntax_kotlin_ts_client(&host, WINDOW, controller, at, Some(file.clone())).await.unwrap();
    let state = |name: &str| preview.items.iter().find(|i| i.name == name).map(|i| i.state.clone()).unwrap();
    assert_eq!(state("NewItem"), ide_language::TsItemState::Reused);
    assert_eq!(state("Order"), ide_language::TsItemState::New);

    ops::doc::doc_open(&host, WINDOW, file.clone()).await.unwrap();
    let include: Vec<String> = preview.items.iter().map(|i| i.name.clone()).collect();
    let edit =
        ops::syntax::syntax_kotlin_ts_insert(&host, WINDOW, preview.client, file.clone(), include).await.unwrap();
    ops::lsp::apply_workspace_edit(&host, WINDOW, edit).await.unwrap();
    ops::doc::doc_save_all(&host, WINDOW).await.unwrap();
    let after = std::fs::read_to_string(&file).unwrap();
    assert!(after.starts_with(&format!("{before}\n")), "the existing text stays first: {after}");
    assert_eq!(after.matches("export interface NewItem").count(), 1, "{after}");
    assert!(after.contains("export interface Order {"), "{after}");

    let outside = ops::syntax::syntax_kotlin_ts_client(
        &host,
        WINDOW,
        root.join("src/main/kotlin/shop/web/OrderController.kt"),
        at,
        Some("../elsewhere.ts".into()),
    )
    .await
    .unwrap_err();
    assert!(outside.message.contains("file of the project"), "{}", outside.message);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_without_a_final_newline_gets_a_blank_line_and_a_client_with_problems_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let (host, root, controller) = open(&base).await;
    let file = write(&root, "src/api/orders.ts", "export const base = \"/api\";");

    let at = Pos::new(line_of(CONTROLLER, "fun addItem"), 8);
    let preview =
        ops::syntax::syntax_kotlin_ts_client(&host, WINDOW, controller.clone(), at, Some(file.clone())).await.unwrap();
    ops::doc::doc_open(&host, WINDOW, file.clone()).await.unwrap();
    let include: Vec<String> = preview.items.iter().map(|i| i.name.clone()).collect();
    let edit =
        ops::syntax::syntax_kotlin_ts_insert(&host, WINDOW, preview.client.clone(), file.clone(), include.clone())
            .await
            .unwrap();
    ops::lsp::apply_workspace_edit(&host, WINDOW, edit).await.unwrap();
    ops::doc::doc_save_all(&host, WINDOW).await.unwrap();
    let after = std::fs::read_to_string(&file).unwrap();
    assert!(after.starts_with("export const base = \"/api\";\n\nexport interface Transport {"), "{after}");

    let mut broken = preview.client;
    broken.problems.push("a type cannot be typed".into());
    let error = ops::syntax::syntax_kotlin_ts_insert(&host, WINDOW, broken, file, include).await.unwrap_err();
    assert!(error.message.contains("problems"), "{}", error.message);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_destination_with_crlf_line_endings_keeps_them() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let (host, root, controller) = open(&base).await;
    let file = write(&root, "src/api/orders.ts", "export const base = \"/api\";\r\nexport const v = 1;\r\n");

    let at = Pos::new(line_of(CONTROLLER, "fun addItem"), 8);
    let preview =
        ops::syntax::syntax_kotlin_ts_client(&host, WINDOW, controller, at, Some(file.clone())).await.unwrap();
    ops::doc::doc_open(&host, WINDOW, file.clone()).await.unwrap();
    let include: Vec<String> = preview.items.iter().map(|i| i.name.clone()).collect();
    let edit =
        ops::syntax::syntax_kotlin_ts_insert(&host, WINDOW, preview.client, file.clone(), include).await.unwrap();
    ops::lsp::apply_workspace_edit(&host, WINDOW, edit).await.unwrap();
    ops::doc::doc_save_all(&host, WINDOW).await.unwrap();
    let after = std::fs::read_to_string(&file).unwrap();
    assert!(
        after.starts_with("export const base = \"/api\";\r\nexport const v = 1;\r\n\r\nexport interface Transport {"),
        "{after:?}"
    );
    assert!(!after.replace("\r\n", "").contains('\n'), "every line ending is CRLF: {after:?}");
}
