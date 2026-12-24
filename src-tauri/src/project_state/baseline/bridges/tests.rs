use super::*;

fn routes(files: &[(&str, &str)]) -> Vec<Route> {
    let sources = files.iter().map(|(p, t)| Source { path: (*p).into(), text: (*t).into() }).collect_vec();
    collect(&sources)
}

fn pair(routes: Vec<Route>, channel: &str, title: &str, sites: [(&str, usize); 2]) {
    let route = routes.into_iter().exactly_one().unwrap();
    assert_eq!((route.channel.as_str(), route.title.as_str()), (channel, title));
    assert_eq!(route.steps, sites.map(|(p, _)| p));
    assert_eq!(route.messages, [title]);
    assert!(route.node_ids.is_empty());
    assert!(route.evidence.iter().all(|e| e.kind == "implementation" && !e.label.is_empty()));
    assert_eq!(route.evidence.len(), if channel == "ipc" { 3 } else { 2 });
    if channel == "ipc" {
        assert_eq!(route.evidence[2].label, "注册命令");
        assert!(route.evidence[2].line.unwrap() > 0);
    }
    assert_eq!(route.evidence[..2].iter().map(|e| (e.path.as_str(), e.line.unwrap())).collect_vec(), sites);
}

const IPC_IMPORT: &str = r#"import { invoke } from "@tauri-apps/api/core";"#;
const REGISTER: &str = "fn boot() { builder.invoke_handler(tauri::generate_handler![orders::reserve_slot]); }";
const COMMAND: &str = "#[tauri::command]\npub(crate) async fn reserve_slot(id: usize) {}";

#[test]
fn referenced_command_is_declared_in_a_distinct_module() {
    let client = format!(
        "<template>排班</template>\n<script setup lang=\"ts\">\n{IPC_IMPORT}\n// 预约时间\nawait invoke<Result<Slot>>('reserve_slot', {{id}});\n</script>"
    );
    let files = [("src/预约.vue", client.as_str()), ("desktop/orders.rs", COMMAND), ("desktop/main.rs", REGISTER)];
    pair(routes(&files), "ipc", "invoke(reserve_slot)", [("src/预约.vue", 5), ("desktop/orders.rs", 2)]);
    assert!(routes(&files[..2]).is_empty());
    let renamed = "import { parse, invoke as call } from '@tauri-apps/api/core';\nreturn call('reserve_slot');";
    pair(
        routes(&[("src/bridge.ts", renamed), files[1], files[2]]),
        "ipc",
        "invoke(reserve_slot)",
        [("src/bridge.ts", 2), ("desktop/orders.rs", 2)],
    );
}

#[test]
fn a_registered_wrapper_must_delegate_to_the_handler_macro() {
    let run = "fn boot() {builder.invoke_handler(expose!{orders { reserve_slot }});}";
    let client = format!("{IPC_IMPORT}\nconst reserve = () => invoke('reserve_slot');");
    let sources = |main: &str| routes(&[("lib/client.ts", &client), ("orders.rs", COMMAND), ("main.rs", main)]);
    assert!(sources(run).is_empty());
    let pass = "macro_rules! expose { ($m:ident { $c:ident }) => { tauri::generate_handler![crate::$m::$c] }; }";
    let ignored = pass.replace("crate::$m::$c", "unrelated");
    assert!(sources(&format!("{ignored}\n{run}")).is_empty());
    pair(sources(&format!("{pass}\n{run}")), "ipc", "invoke(reserve_slot)", [("lib/client.ts", 2), ("orders.rs", 2)]);
}

#[test]
fn names_in_imports_strings_examples_and_unregistered_commands_do_not_make_edges() {
    for body in [
        "",
        "// invoke('reserve_slot')",
        "/* 实例\ninvoke('reserve_slot')\n*/",
        "const s = \"invoke('reserve_slot')\";",
        "const sample = `\ninvoke('reserve_slot')\n`;",
        "other.invoke('reserve_slot')",
        "const pattern = /example invoke('reserve_slot')/;",
        "invoke('reserve_' + name)",
        "invoke(name)",
    ] {
        let c = format!("{IPC_IMPORT}\n{body}");
        assert!(routes(&[("main.ts", &c), ("desktop/orders.rs", COMMAND), ("app.rs", REGISTER)]).is_empty(), "{body}");
    }
    let c = format!("{IPC_IMPORT}\ninvoke('reserve_slot')");
    for path in ["tests/client.ts", "src/client.spec.ts", "src/fixture.test.js", "examples/index.js", "docs/template.js", "demo/mock.ts"] {
        assert!(routes(&[(path, &c), ("orders.rs", COMMAND), ("app.rs", REGISTER)]).is_empty(), "{path}");
    }
    for owner in [
        "fn reserve_slot() {}",
        "#[cfg(test)]\n#[tauri::command] fn reserve_slot() {}",
        "/* #[tauri::command] fn reserve_slot() {} */",
        "const S: &str = r#\"#[tauri::command] fn reserve_slot() {}\"#;",
    ] {
        assert!(routes(&[("main.ts", &c), ("orders.rs", owner), ("app.rs", REGISTER)]).is_empty(), "{owner}");
    }
    assert!(routes(&[("main.ts", &c), ("orders.rs", COMMAND), ("app.rs", &REGISTER.replace("reserve_slot", "cancel_slot"))]).is_empty());
    assert!(routes(&[("main.ts", &c), ("other.rs", COMMAND), ("app.rs", REGISTER)]).is_empty());
    assert!(routes(&[("main.ts", &c), ("a/orders.rs", COMMAND), ("b/orders.rs", COMMAND), ("app.rs", REGISTER)]).is_empty());
    assert!(routes(&[("main.ts", "invoke('reserve_slot')"), ("orders.rs", COMMAND), ("app.rs", REGISTER)]).is_empty());
}

const SERVER: &str = "from fastapi import FastAPI\napp = FastAPI()\n@app.post('/v1/orders')\nasync def add_order(): pass";
const JS: &str = "import express from 'express';\nconst app=express();\napp.post('/v1/orders', createOrder);";
const SEND: &str = "const data = await fetch('/v1/orders', { method: 'POST', body });";

#[test]
fn locally_bound_clients_cannot_prove_a_transport() {
    let mut unexpected = Vec::new();
    for src in [
        "function book(fetch) { return fetch('/v1/orders', {method:'POST'}); }",
        "const book = ({ fetch }) => fetch('/v1/orders', {method:'POST'});",
        "import { request as fetch } from 'client'; fetch('/v1/orders',{method:'POST'});",
        "function demo(invoke) { invoke('reserve_slot'); }",
        "function demo() { const invoke = local; invoke('reserve_slot'); }",
        "const demo = (invoke: Function) => invoke('reserve_slot');",
    ] {
        let doc = format!("{IPC_IMPORT}\n{src}");
        if !routes(&[("client.ts", &doc), ("backend.py", SERVER), ("orders.rs", COMMAND), ("main.rs", REGISTER)]).is_empty() {
            unexpected.push(src);
        }
    }
    assert!(unexpected.is_empty(), "{unexpected:#?}");
}

#[test]
fn comments_and_indistinguishable_receivers_cannot_supply_an_edge() {
    for src in [format!("/* example\n{SEND}\n*/"), format!("// 示例 {SEND}")] {
        assert!(routes(&[("client.ts", &src), ("server.py", SERVER)]).is_empty());
    }
    let client = format!("{IPC_IMPORT}\ninvoke('reserve_slot')");
    let commented = format!("<!-- <script>\n{client}\n</script> -->\n<script>export default {{}}</script>");
    assert!(routes(&[("screen.vue", &commented), ("orders.rs", COMMAND), ("main.rs", REGISTER)]).is_empty());
    assert!(routes(&[("client.ts", &client), ("orders.rs", COMMAND), ("one.rs", REGISTER), ("two.rs", REGISTER)]).is_empty());
    assert!(routes(&[("client.ts", SEND), ("a/server.py", SERVER), ("b/server.py", SERVER)]).is_empty());
    let alternate = SERVER.replace("'/v1/orders')", "'/v1/orders', status_code=201)");
    assert!(routes(&[("client.ts", SEND), ("a/server.py", SERVER), ("b/server.py", &alternate)]).is_empty());
}

#[test]
fn a_same_origin_request_has_one_matching_method_and_static_path() {
    for file in [("server.py", SERVER), ("src/router.js", JS)] {
        pair(routes(&[("client.ts", SEND), file]), "http", "POST /v1/orders", [("client.ts", 1), (file.0, 3)]);
    }
    let get = "const express = require('express'); const api=express(); api.get('/list', list);";
    pair(routes(&[("server.js", get), ("view.js", "fetch('/list')")]), "http", "GET /list", [("view.js", 1), ("server.js", 1)]);
    let nested = "fetch('/v1/orders',{headers: {method:'GET'}, method:'POST', body:JSON.stringify(row)})";
    pair(routes(&[("app.js", nested), ("api.py", SERVER)]), "http", "POST /v1/orders", [("app.js", 1), ("api.py", 3)]);
}

#[test]
fn origins_duplicate_destinations_indirection_and_docstrings_are_not_routes() {
    for s in [
        "fetch('/v1/orders')",
        "fetch('/v1/orders', opts)",
        "fetch('/v1/orders', {method: method})",
        "fetch('/v1/orders', {method:'POST', ...params})",
        "fetch('/v1/orders', {method:'POST', method:'GET'})",
        "fetch('/v1/orders', {method:'POST', [option]:value})",
        "fetch('/v1/orders', {headers: {method:'POST'}})",
        "const fetch=client.bind(null);fetch('/v1/orders', {method:'POST'})",
        "test('sample',()=>fetch('/v1/orders', {method:'POST'}))",
        "other.fetch('/v1/orders', {method:'POST'})",
        "fetch('/v1/orders'+suffix, {method:'POST'})",
        "fetch('https://example.org/v1/orders',{method:'POST'})",
        "fetch('//api.example.org/v1/orders',{method:'POST'})",
        "fetch('/v1/orders?token=hidden',{method:'POST'})",
    ] {
        assert!(routes(&[("screen.ts", s), ("server.py", SERVER)]).is_empty(), "{s}");
    }
    assert!(routes(&[("api.js", &format!("{JS}\n{SEND}"))]).is_empty());
    assert!(routes(&[("screen.ts", SEND), ("server.py", SERVER), ("server.js", JS)]).is_empty());
    assert!(routes(&[("screen.ts", SEND), ("server.py", &format!("\"\"\"\n{SERVER}\n\"\"\""))]).is_empty());
    assert!(routes(&[("screen.ts", SEND), ("client.ts", "other.post('/v1/orders', data)")]).is_empty());
    assert!(routes(&[("screen.ts", SEND), ("server.js", "app.post('/v1/orders', body)")]).is_empty());
}

#[test]
fn shadowed_or_replaced_servers_are_not_unique_receivers() {
    let cases = [
        ("server.js", "import express from 'express'; const app = express(); function demo(app) { app.post('/v1/orders', createOrder); }"),
        ("server.js", "import express from 'express'; const app = express(); const demo = (app) => app.post('/v1/orders', createOrder);"),
        ("server.js", "import express from 'express'; const app = express(); { const app = another(); app.post('/v1/orders', createOrder); }"),
        ("server.py", "from fastapi import FastAPI\napp = FastAPI()\napp = another()\n@app.post('/v1/orders')\ndef show(): pass"),
        ("server.py", "from fastapi import FastAPI\napp = FastAPI()\ndef demo(app):\n    @app.post('/v1/orders')\n    def show(): pass"),
    ];
    let leaked = cases.iter().filter(|&&server| !routes(&[("client.ts", SEND), server]).is_empty()).collect_vec();
    assert!(leaked.is_empty(), "{leaked:?}");
}

#[test]
fn a_shadowed_factory_or_a_different_property_must_not_supply_a_server() {
    let cases = [
        ("server.js", "import express from 'express'; function demo(express) { const app=express(); app.post('/v1/orders', createOrder); }"),
        ("server.py", "from fastapi import FastAPI as Original\napp = FastAPI()\n@app.post('/v1/orders')\ndef show(): pass"),
        ("server.py", "from fastapi import FastAPI\nFastAPI = replacement\napp = FastAPI()\n@app.post('/v1/orders')\ndef show(): pass"),
        ("server.py", "from fastapi import FastAPI\nstore.app = FastAPI()\n@app.post('/v1/orders')\ndef show(): pass"),
    ];
    let leaked = cases.iter().filter(|&&server| !routes(&[("client.ts", SEND), server]).is_empty()).collect_vec();
    assert!(leaked.is_empty(), "{leaked:?}");
    let exported = format!("{JS}\napp.use(express.json());\napp.listen(3000);\nmodule.exports = app;");
    pair(routes(&[("client.ts", SEND), ("server.js", &exported)]), "http", "POST /v1/orders", [("client.ts", 1), ("server.js", 3)]);
}
