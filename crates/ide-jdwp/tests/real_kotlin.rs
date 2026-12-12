//! Kotlin debugging through the JDWP link against `fixtures/kotlin-coroutines` in a real JVM, with
//! the test playing the debug adapter: the Coroutines tab's reader (a breakpoint in `tick`), and
//! steps, evaluation and Kotlin values in `checkOut`:
//!
//! ```text
//! OPENIDEA_TEST_JAVA=<jdk>/bin/java cargo test -p ide-jdwp --test real_kotlin -- --ignored
//! ```
//!
//! The classpath comes from `gradle -q printClasspath` in the fixture (or `OPENIDEA_TEST_COROUTINES_CP`).

use ide_jdwp::{
    HEADER_LEN, Header, IdSizes, JdwpLink, LinkInspector, LinkOptions, LinkState, Reader, StepDepth, StepThrough,
    Writer,
};
use ide_jvm_inspect::{Coroutine, CoroutineState};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const WAIT: Duration = Duration::from_secs(60);

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/kotlin-coroutines")
}

/// Gradle runs once for all the tests, not once per test at the same time.
fn classpath() -> String {
    static CLASSPATH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    CLASSPATH
        .get_or_init(|| {
            if let Ok(cp) = std::env::var("OPENIDEA_TEST_COROUTINES_CP") {
                return cp;
            }
            let out = Command::new("gradle")
                .args(["-q", "-Dorg.gradle.jvmargs=-Xmx1536m", "classes", "printClasspath"])
                .current_dir(fixture())
                .output()
                .expect("gradle");
            assert!(out.status.success(), "gradle failed: {}", String::from_utf8_lossy(&out.stderr));
            let text = String::from_utf8_lossy(&out.stdout);
            let entries: Vec<&str> = text.lines().filter_map(|l| l.strip_prefix("CP ")).collect();
            entries.join(if cfg!(windows) { ";" } else { ":" })
        })
        .clone()
}

/// The line of the fixture's `file` that contains `marker`.
fn line_in(file: &str, marker: &str) -> u32 {
    let text = std::fs::read_to_string(fixture().join("src/main/kotlin/com/example/orders").join(file)).unwrap();
    text.lines().position(|l| l.contains(marker)).expect(marker) as u32 + 1
}

fn line_of(marker: &str) -> u32 {
    line_in("Orders.kt", marker)
}

struct Jvm {
    child: Child,
    lines: mpsc::Receiver<String>,
}

impl Drop for Jvm {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Jvm {
    fn launch_main(main: &str, probes: bool) -> Jvm {
        let java = std::env::var("OPENIDEA_TEST_JAVA").expect("OPENIDEA_TEST_JAVA");
        let cp = classpath();
        let mut command = Command::new(java);
        command.arg("-Xmx256m").arg("-agentlib:jdwp=transport=dt_socket,server=y,suspend=n,address=127.0.0.1:0");
        if probes {
            let jar = cp.split([':', ';']).find(|e| e.contains("kotlinx-coroutines-core")).expect("coroutines jar");
            command.arg(format!("-javaagent:{jar}"));
            command.arg("-Dkotlinx.coroutines.debug.enable.creation.stack.trace=true");
        }
        command.args(["-cp", &cp, main]);
        let mut child = command.stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Jvm { child, lines }
    }

    fn line_starting(&self, prefix: &str) -> String {
        loop {
            let line = self.lines.recv_timeout(WAIT).unwrap_or_else(|e| panic!("no line {prefix:?}: {e}"));
            if line.starts_with(prefix) {
                return line;
            }
        }
    }
}

/// Just enough of a debug adapter to set a breakpoint and hold the stop.
struct Adapter {
    stream: TcpStream,
    next_id: u32,
    sizes: IdSizes,
    /// Events that came while a reply was awaited: the JVM can send a step's event before its
    /// reply to the `Resume` that started it.
    events: std::collections::VecDeque<Vec<u8>>,
}

impl Adapter {
    async fn connect(port: u16) -> Adapter {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stream.write_all(b"JDWP-Handshake").await.unwrap();
        let mut handshake = [0; 14];
        stream.read_exact(&mut handshake).await.unwrap();
        let mut adapter = Adapter { stream, next_id: 1, sizes: SIZES, events: Default::default() };
        let sizes = adapter.ok(1, 7, Vec::new()).await;
        adapter.sizes = IdSizes::parse(&sizes).unwrap();
        adapter
    }

    async fn packet(&mut self) -> (Header, Vec<u8>) {
        let mut header = [0; HEADER_LEN];
        self.stream.read_exact(&mut header).await.unwrap();
        let h = Header::parse(&header);
        let mut body = vec![0; h.length as usize - HEADER_LEN];
        self.stream.read_exact(&mut body).await.unwrap();
        (h, body)
    }

    async fn ok(&mut self, set: u8, cmd: u8, body: Vec<u8>) -> Vec<u8> {
        let id = self.next_id;
        self.next_id += 1;
        let mut packet = Header::command_bytes(id, set, cmd, body.len()).to_vec();
        packet.extend_from_slice(&body);
        self.stream.write_all(&packet).await.unwrap();
        loop {
            let (h, body) = self.packet().await;
            if h.is_reply() && h.id == id {
                assert_eq!(h.error(), 0, "{set}/{cmd} failed");
                return body;
            }
            if !h.is_reply() && h.command() == (64, 100) {
                self.events.push_back(body);
            }
        }
    }

    /// Waits for the next event packet; the thread of its first event.
    async fn event(&mut self) -> u64 {
        let body = loop {
            if let Some(body) = self.events.pop_front() {
                break body;
            }
            if let (h, body) = self.packet().await
                && !h.is_reply()
                && h.command() == (64, 100)
            {
                break body;
            }
        };
        let mut r = Reader::new(&body);
        r.u8().unwrap();
        r.i32().unwrap();
        r.u8().unwrap();
        r.i32().unwrap();
        r.id(self.sizes.object).unwrap_or(0)
    }

    /// One line step of `thread` (`depth`: 0 into, 1 over, 2 out), the way JDI asks: Count(1).
    /// Returns once it stopped.
    async fn step(&mut self, thread: u64, depth: i32) {
        let mut w = Writer::new();
        w.u8(1); // SINGLE_STEP
        w.u8(2); // SUSPEND_ALL
        w.i32(2);
        w.u8(10); // Step
        w.id(thread, self.sizes.object);
        w.i32(1); // LINE
        w.i32(depth);
        w.u8(1); // Count
        w.i32(1);
        self.ok(15, 1, w.into_vec()).await;
        self.ok(1, 9, Vec::new()).await;
        tokio::time::timeout(WAIT, self.event()).await.expect("the step ends");
    }

    async fn clear_breakpoints(&mut self) {
        let mut w = Writer::new();
        w.u8(2);
        self.ok(15, 3, w.into_vec()).await;
    }

    async fn break_at_start(&mut self, class: &str, method: &str) {
        let mut w = Writer::new();
        w.string(class);
        let reply = self.ok(1, 2, w.into_vec()).await;
        let mut r = Reader::new(&reply);
        assert_eq!(r.count().unwrap(), 1, "{class} loaded");
        r.u8().unwrap();
        let class = r.id(self.sizes.reference_type).unwrap();
        let mut w = Writer::new();
        w.id(class, self.sizes.reference_type);
        let reply = self.ok(2, 5, w.into_vec()).await;
        let mut r = Reader::new(&reply);
        let mut found = None;
        for _ in 0..r.count().unwrap() {
            let id = r.id(self.sizes.method).unwrap();
            let name = r.string().unwrap();
            r.string().unwrap();
            r.i32().unwrap();
            if name == method {
                found = Some(id);
            }
        }
        let mut w = Writer::new();
        w.u8(2); // BREAKPOINT
        w.u8(2); // SUSPEND_ALL
        w.i32(1);
        w.u8(7); // LocationOnly
        w.u8(1); // CLASS
        w.id(class, self.sizes.reference_type);
        w.id(found.expect(method), self.sizes.method);
        w.i64(0);
        self.ok(15, 1, w.into_vec()).await;
    }
}

const SIZES: IdSizes = IdSizes { field: 8, method: 8, object: 8, reference_type: 8, frame: 8 };

async fn stopped(probes: bool) -> (Jvm, JdwpLink, Adapter) {
    let (jvm, link, adapter, _) = stopped_in("com.example.orders.OrdersKt", "tick", probes).await;
    (jvm, link, adapter)
}

/// The JVM running `main`, stopped at the start of `method` of the main class; and the thread.
async fn stopped_in(main: &str, method: &str, probes: bool) -> (Jvm, JdwpLink, Adapter, u64) {
    let jvm = Jvm::launch_main(main, probes);
    let listening = jvm.line_starting("Listening for transport dt_socket at address: ");
    let port: u16 = listening.rsplit(' ').next().unwrap().trim().parse().unwrap();
    jvm.line_starting("READY");
    let (link, adapter_port) =
        JdwpLink::start("127.0.0.1".into(), port, LinkOptions { hold_resumes: false }).await.unwrap();
    let mut adapter = Adapter::connect(adapter_port).await;
    let signature = format!("L{};", main.replace('.', "/"));
    adapter.break_at_start(&signature, method).await;
    let thread = tokio::time::timeout(WAIT, adapter.event()).await.expect("the breakpoint");
    let mut states = link.subscribe();
    let suspended = states.wait_for(|s| matches!(s, LinkState::Suspended { thread: Some(_), .. }));
    tokio::time::timeout(WAIT, suspended).await.unwrap().unwrap();
    (jvm, link, adapter, thread)
}

fn named<'a>(all: &'a [Coroutine], name: &str) -> &'a Coroutine {
    all.iter().find(|c| c.name == name).unwrap_or_else(|| panic!("no coroutine {name:?} in {all:#?}"))
}

fn top(c: &Coroutine) -> (String, Option<u32>) {
    let f = c.stack.first().unwrap_or_else(|| panic!("{} has no stack", c.name));
    (format!("{}.{}", f.class_name, f.method), f.line)
}

async fn check(probes: bool) {
    let (_jvm, link, _adapter) = stopped(probes).await;
    let inspector = LinkInspector::new(link.clone());
    let started = Instant::now();
    let all = inspector.coroutines().await.expect("coroutines");
    eprintln!("timing: coroutines() = {} in {:?}", all.len(), started.elapsed());
    for c in &all {
        eprintln!("{} {:?} {:?} {:?} {:?}", c.title(), c.state, c.dispatcher, c.thread, c.kind);
        for f in &c.stack {
            eprintln!("    {}", f.display());
        }
        for f in &c.creation_stack {
            eprintln!("    created at {}", f.display());
        }
    }

    let checkout = named(&all, "checkout");
    assert_eq!(checkout.state, CoroutineState::Suspended);
    assert_eq!(checkout.kind, "StandaloneCoroutine");
    assert_eq!(
        top(checkout),
        ("com.example.orders.OrdersKt.fetchPrice".into(), Some(line_of("delay(60_000) // suspension")))
    );
    let callers: Vec<&str> = checkout.stack.iter().map(|f| f.method.as_str()).collect();
    assert_eq!(&callers[..2], ["fetchPrice", "loadCart"], "the suspended stack walks up to the caller");
    assert_eq!(checkout.dispatcher.as_deref(), Some("BlockingEventLoop"));

    let audit = named(&all, "audit");
    assert_eq!(audit.state, CoroutineState::Suspended);
    assert!(audit.stack.iter().any(|f| f.method == "invokeSuspend" && f.class_name.contains("audit")), "{audit:#?}");

    let report = named(&all, "report");
    assert_eq!(report.state, CoroutineState::Created);
    assert_eq!(report.kind, "LazyDeferredCoroutine");

    let pricing = named(&all, "pricing");
    assert_eq!(pricing.state, CoroutineState::Running);
    assert_eq!(pricing.dispatcher.as_deref(), Some("Dispatchers.Default"));
    assert!(pricing.thread.as_deref().is_some_and(|t| t.starts_with("DefaultDispatcher-worker")), "{pricing:#?}");

    let main = named(&all, "main");
    assert_eq!(main.kind, "BlockingCoroutine");

    // The stopped thread runs `pricing`, resumed after `yield`: its caller is the `launch` lambda.
    let LinkState::Suspended { thread, .. } = link.state() else { panic!("not suspended") };
    let stack = inspector.async_stack(thread, "").await.expect("async stack").expect("a coroutine on the thread");
    eprintln!("async stack of {}: {:?}", stack.coroutine, stack.frames.iter().map(|f| f.display()).collect::<Vec<_>>());
    assert_eq!(stack.coroutine, "\"pricing\"");
    assert!(
        stack.frames.first().is_some_and(|f| f.method == "invokeSuspend" && f.class_name.contains("OrdersKt$main$"))
    );

    if probes {
        assert!(all.iter().all(|c| c.number.is_some()), "DebugProbes number every coroutine");
        assert!(
            checkout.creation_stack.iter().any(|f| f.class_name.contains("OrdersKt")),
            "the creation stack reaches main: {:#?}",
            checkout.creation_stack
        );
    } else {
        assert!(all.iter().all(|c| c.number.is_none() && c.creation_stack.is_empty()));
    }
}

#[tokio::test]
#[ignore = "needs a JDK and Gradle: OPENIDEA_TEST_JAVA=<jdk>/bin/java"]
async fn coroutines_are_read_from_the_heap() {
    check(false).await;
}

#[tokio::test]
#[ignore = "needs a JDK and Gradle: OPENIDEA_TEST_JAVA=<jdk>/bin/java"]
async fn debug_probes_add_numbers_and_creation_stacks() {
    check(true).await;
}

fn basket_line(marker: &str) -> u32 {
    line_in("Basket.kt", marker)
}

/// Steps `asked` from where `thread` stands and on through hidden code, the way ide-dap does after
/// an adapter's step; the line it ends at, and how many stops were hidden.
async fn visible_step(adapter: &mut Adapter, inspector: &LinkInspector, thread: u64, asked: StepDepth) -> (u32, usize) {
    let mut through = StepThrough::new(asked);
    let mut depth = asked;
    let mut hidden = 0;
    loop {
        adapter.step(thread, depth.jdwp()).await;
        let why = inspector.hidden_step(thread).await.expect("hidden_step");
        if let Some(why) = &why {
            eprintln!("    hidden: {why:?}");
            hidden += 1;
        }
        match through.next(why.as_ref()) {
            Some(next) => depth = next,
            None => {
                assert!(why.is_none(), "stepping never leaves hidden code");
                let at = inspector.frame_line(thread, 0).await.unwrap().unwrap();
                assert_eq!(at.class_name, "com.example.orders.BasketKt", "{at:?}");
                return (at.line.unwrap(), hidden);
            }
        }
    }
}

async fn eval(inspector: &LinkInspector, thread: u64, text: &str) -> Result<String, String> {
    let out = inspector.evaluate_kotlin(thread, 0, text).await.map(|e| e.value).map_err(|e| e.to_string());
    eprintln!("    {text} = {out:?}");
    out
}

#[tokio::test]
#[ignore = "needs a JDK and Gradle: OPENIDEA_TEST_JAVA=<jdk>/bin/java"]
async fn kotlin_steps_skip_the_runtime_and_expressions_read_the_frame() {
    let (_jvm, _link, mut adapter, thread) = stopped_in("com.example.orders.BasketKt", "checkOut", false).await;
    adapter.clear_breakpoints().await;
    let inspector = LinkInspector::new(_link.clone());
    let file_lines = std::fs::read_to_string(fixture().join("src/main/kotlin/com/example/orders/Basket.kt"))
        .unwrap()
        .lines()
        .count() as u32;

    // Step Over through `map`: its inlined body (lines past the file's end) is hidden.
    let lazy_line = basket_line("val discount by lazy");
    let mut hidden = 0;
    let mut line = 0;
    while line != lazy_line {
        let (at, skipped) = visible_step(&mut adapter, &inspector, thread, StepDepth::Over).await;
        eprintln!("  over -> {at}");
        assert!(at <= file_lines, "a step stopped past the end of Basket.kt: {at}");
        hidden += skipped;
        line = at;
    }
    assert!(hidden > 0, "the inlined `map` was stepped through");

    // Step Into `lazy { }` (the first call: its lambda is allocated in hidden JDK frames) steps
    // out of the runtime and ends on the next line.
    let (at, _) = visible_step(&mut adapter, &inspector, thread, StepDepth::Into).await;
    assert_eq!(at, basket_line("val saved"), "Step Into a runtime call stays in checkOut");

    // Step Into on `owner.let { }` enters the lambda.
    while line != basket_line("val label = owner.let") {
        line = visible_step(&mut adapter, &inspector, thread, StepDepth::Over).await.0;
    }
    let (at, _) = visible_step(&mut adapter, &inspector, thread, StepDepth::Into).await;
    assert_eq!(at, basket_line("the lambda of `let`"), "Step Into `let` enters its lambda");
    while line != basket_line("checkOut: done") {
        line = visible_step(&mut adapter, &inspector, thread, StepDepth::Over).await.0;
    }

    assert_eq!(eval(&inspector, thread, "prices.map { it * 2 }").await.unwrap(), "[6, 8, 10]");
    assert_eq!(eval(&inspector, thread, "prices.sum() - 1").await.unwrap(), "11");
    assert_eq!(
        eval(&inspector, thread, "basket.items.filter { it.price > 3 }.map { it.name }").await.unwrap(),
        "[pear, plum]"
    );
    assert_eq!(eval(&inspector, thread, "\"$label!\"").await.unwrap(), "\"ADA:3!\"");
    assert_eq!(eval(&inspector, thread, "prices[1] + prices.size").await.unwrap(), "7");
    assert_eq!(eval(&inspector, thread, "prices.joinToString(\"-\")").await.unwrap(), "\"3-4-5\"");
    assert_eq!(eval(&inspector, thread, "basket.items.maxByOrNull { it.price }?.name").await.unwrap(), "\"plum\"");
    assert_eq!(eval(&inspector, thread, "owner == \"ada\" && 4 in prices").await.unwrap(), "true");
    assert_eq!(
        eval(&inspector, thread, "failed").await.unwrap(),
        "Failure(java.lang.IllegalStateException: out of stock)"
    );
    assert_eq!(eval(&inspector, thread, "failed.isFailure").await.unwrap(), "true");
    assert_eq!(eval(&inspector, thread, "boxedFailure?.isSuccess").await.unwrap(), "false");
    assert_eq!(eval(&inspector, thread, "boxedFailure?.getOrDefault(5)").await.unwrap(), "5");
    assert_eq!(eval(&inspector, thread, "boxedSuccess?.getOrNull()").await.unwrap(), "7");
    let boxed = inspector.kotlin_local_display(thread, 0, "boxedSuccess").await.unwrap().unwrap();
    assert_eq!(boxed.value, "Success(7)");
    let boxed = inspector.kotlin_local_display(thread, 0, "boxedFailure").await.unwrap().unwrap();
    assert_eq!(boxed.value, "Failure(java.lang.IllegalStateException: out of stock)");
    assert_eq!(eval(&inspector, thread, "saved").await.unwrap(), "Cents(amount=250)");
    assert!(eval(&inspector, thread, "discount").await.unwrap_err().contains("not initialized"));
    assert!(eval(&inspector, thread, "basket.total").await.unwrap_err().contains("getters are not called"));
    assert!(eval(&inspector, thread, "prices = null").await.is_err());

    let delegate = inspector.kotlin_local_display(thread, 0, "discount$delegate").await.unwrap().unwrap();
    assert_eq!(delegate.value, "Lazy value not initialized yet.");
    let failed = inspector.kotlin_local_display(thread, 0, "failed").await.unwrap().unwrap();
    assert_eq!(failed.value, "Failure(java.lang.IllegalStateException: out of stock)");
    assert!(inspector.kotlin_local_display(thread, 0, "prices").await.unwrap().is_none());

    // Past the template, the lazy value is computed: the delegate shows it.
    visible_step(&mut adapter, &inspector, thread, StepDepth::Over).await;
    let delegate = inspector.kotlin_local_display(thread, 0, "discount$delegate").await.unwrap().unwrap();
    assert_eq!(delegate.value, "15");
    assert_eq!(eval(&inspector, thread, "discount + 1").await.unwrap(), "16");
}
