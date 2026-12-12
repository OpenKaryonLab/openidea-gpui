"""Two real Step Into operations using the launch settings supplied by the GPUI test."""
import json
import pathlib
import sys
import tempfile
import time

repo = pathlib.Path(__file__).resolve().parents[4]
sys.path.append(str(repo / "java/jvm-inspect/tests"))
sys.dont_write_bytecode = True
from jdtls_harness import debug_session, start_jdtls, stop_jdtls, wait_ready


def step(lsp, main, args, expected):
    session = debug_session(lsp, "openidea-stepping")
    try:
        session.start("launch", args)
        session.wait_event(lambda e: e["event"] == "initialized", 60, "initialized")
        session.request("setBreakpoints", {"source": {"path": str(main)}, "breakpoints": [{"line": 3}]})
        session.request("configurationDone")
        stopped = session.wait_event(lambda e: e["event"] == "stopped", 60, "breakpoint")
        session.request("stepIn", {"threadId": stopped["body"]["threadId"]})
        stopped = session.wait_event(lambda e: e["event"] == "stopped", 60, "step")
        frames = session.request("stackTrace", {"threadId": stopped["body"]["threadId"]})["body"]["stackFrames"]
        actual = (frames[0]["source"]["name"], frames[0]["line"])
        print("Step Into", args["stepFilters"]["skipClasses"], actual)
        assert actual == expected, (actual, expected)
    finally:
        session.request("disconnect", {"terminateDebuggee": True})


def run(work, jdtls, bundle, launches):
    project = work / "project"
    src = project / "src"
    src.mkdir(parents=True)
    main = src / "Main.java"
    main.write_text("""public class Main {
    public static void main(String[] args) {
        int n = Worker.compute(5);
        n = n + 3;
        System.out.println(n);
    }
}
""")
    (src / "Worker.java").write_text("""public class Worker {
    public static int compute(int n) {
        return n * 2;
    }
}
""")
    server, lsp, _ = start_jdtls(jdtls, work, project, [bundle], ["vscode.java.startDebugSession"])
    try:
        wait_ready(lsp)
        lsp.notify("textDocument/didOpen", {"textDocument": {
            "uri": main.as_uri(), "languageId": "java", "version": 1, "text": main.read_text()
        }})
        for _ in range(30):
            result = lsp.command("vscode.java.resolveMainClass", project.as_uri())
            if result:
                break
            time.sleep(2)
        name = result[0]["projectName"]
        modules, cp = lsp.command("vscode.java.resolveClasspath", result[0]["mainClass"], name)
        for args, expected in zip(launches, [("Worker.java", 3), ("Main.java", 4)], strict=True):
            args.update(mainClass="Main", projectName=name, modulePaths=modules, classPaths=cp,
                        cwd=str(project), console="internalConsole", shortenCommandLine="none")
            step(lsp, main, args, expected)
    finally:
        stop_jdtls(server, lsp)


with tempfile.TemporaryDirectory(prefix="openidea-stepping-") as tmp:
    run(pathlib.Path(tmp).resolve(), pathlib.Path(sys.argv[1]).resolve(),
        pathlib.Path(sys.argv[2]).resolve(), json.loads(sys.argv[3]))
