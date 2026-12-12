// A disposable Node process for a trusted project. Pass primitive data only.
// Neither host functions nor objects cross into the VM. Even serialization
// happens inside the timed evaluation so script-defined getters cannot hang it.
"use strict";
const {runInNewContext} = require("node:vm");
const input = JSON.parse(require("node:fs").readFileSync(0, "utf8"));
const code = `
(() => {
    "use strict";
    const data = JSON.parse(payload);
    const values = Object.assign(Object.create(null), data.globals);
    const lines = [];
    const log = s => { if (lines.length < 100) lines.push(String(s).slice(0, 2048)); };
    const response = data.response;
    const headers = response.headers;
    response.headers = {
        valueOf: name => headers.find(([k]) => k.toLowerCase() === name.toLowerCase())?.[1],
        valuesOf: name => headers.filter(([k]) => k.toLowerCase() === name.toLowerCase()).map(p => p[1])
    };
    try { response.body = JSON.parse(response.body); } catch {}
    const client = {
        global: {
            set(k, v) { values[k] = String(v); },
            get(k) { return values[k]; },
            isEmpty() { return !Object.keys(values).length; },
            clear(k) { delete values[k]; },
            clearAll() { for (const k of Object.keys(values)) delete values[k]; }
        },
        log,
        assert(ok, message = "Assertion failed") { if (!ok) throw new Error(message); },
        test(name, f) {
            try { f(); log("PASS  " + name); }
            catch (e) { log("FAIL  " + name + " · " + e.message); }
        }
    };
    try { (() => {\n` + input.script + `\n})(); }
    catch (e) { log("Error · " + e.message); return JSON.stringify({lines}); }
    return JSON.stringify({lines, values});
})()`;
try {
    const result = runInNewContext(code, Object.assign(Object.create(null), {payload: JSON.stringify(input.data)}), {
        timeout: 500, contextCodeGeneration: { strings: false, wasm: false }, microtaskMode: "afterEvaluate"
    });
    if (typeof result === "string" && Buffer.byteLength(result) <= 262144)
        process.stdout.write(result);
    else process.stdout.write(JSON.stringify({lines:["Error · Output exceeds 256 KiB"]}));
} catch (err) {
    process.stdout.write(JSON.stringify({lines:[err?.code === "ERR_SCRIPT_EXECUTION_TIMEOUT"
        ? "Error · Handler timed out" : "Error · Invalid response handler"]}));
}
