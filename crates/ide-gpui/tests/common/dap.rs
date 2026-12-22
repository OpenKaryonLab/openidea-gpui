/// The DAP server normally started inside jdtls. Record what it actually receives over TCP.
pub fn java_adapter(refuse_breakpoints: bool) -> (u16, std::sync::mpsc::Receiver<serde_json::Value>) {
    use serde_json::{Value, json};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};

    fn send(socket: &mut TcpStream, body: Value) {
        let body = body.to_string();
        write!(socket, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    }

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(std::time::Duration::from_secs(30))).unwrap();
        let mut stream = BufReader::new(socket.try_clone().unwrap());
        let mut seq = 0;
        loop {
            let mut size = None;
            loop {
                let mut line = String::new();
                if stream.read_line(&mut line).unwrap() == 0 {
                    return;
                }
                if line.trim().is_empty() {
                    break;
                }
                if let Some((key, value)) = line.split_once(':')
                    && key.eq_ignore_ascii_case("Content-Length")
                {
                    size = Some(value.trim().parse::<usize>().unwrap());
                }
            }
            let mut data = vec![0; size.unwrap()];
            stream.read_exact(&mut data).unwrap();
            let request: Value = serde_json::from_slice(&data).unwrap();
            let command = request["command"].as_str().unwrap();
            let body = match command {
                "initialize" => json!({"supportsConfigurationDoneRequest": true}),
                "attach" => {
                    tx.send(request["arguments"].clone()).unwrap();
                    seq += 1;
                    send(&mut socket, json!({"seq": seq, "type": "event", "event": "initialized"}));
                    json!({})
                }
                _ => json!({}),
            };
            seq += 1;
            let refused = refuse_breakpoints && command == "setBreakpoints";
            let mut reply = json!({"seq": seq, "type": "response", "request_seq": request["seq"],
                "command": command, "success": !refused, "body": body});
            if refused {
                reply["message"] = json!("test adapter refused breakpoints");
            }
            send(&mut socket, reply);
            if command == "disconnect" {
                return;
            }
        }
    });
    (port, rx)
}

/// Starts a debug session named "Scripted" against an adapter whose answers `answer(command, arguments)` gives; it
/// stops at a breakpoint of thread 1 once it is configured. Every request goes to the returned channel.
pub fn scripted(
    rig: &mut super::Rig,
    answer: fn(&str, &serde_json::Value) -> serde_json::Value,
) -> std::sync::mpsc::Receiver<(String, serde_json::Value)> {
    use ide_dap::{SessionOwner, adapter::AdapterIo};
    use ide_jsonrpc::framing;
    use serde_json::{Value, json};

    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let (tx, rx) = std::sync::mpsc::channel();
    let task = rig.cx.update(|_, cx| {
        backend.call_trusted(cx, move |host, w| async move {
            let (client, server) = tokio::io::duplex(16384);
            let (reader, writer) = tokio::io::split(client);
            let io = AdapterIo {
                launch_after_configuration: false,
                reader: Box::new(reader),
                writer: Box::new(writer),
                child: None,
                port: None,
                stderr: Default::default(),
                program_output: None,
            };
            tokio::spawn(async move {
                let (reader, mut writer) = tokio::io::split(server);
                let mut reader = tokio::io::BufReader::new(reader);
                let mut seq = 1;
                while let Ok(Some(bytes)) = framing::read_message(&mut reader).await {
                    let msg: Value = serde_json::from_slice(&bytes).unwrap();
                    let command = msg["command"].as_str().unwrap();
                    tx.send((command.to_owned(), msg["arguments"].clone())).ok();
                    let mut body = answer(command, &msg["arguments"]);
                    if command == "initialize" && body.is_null() {
                        body = json!({"supportsConfigurationDoneRequest": true});
                    } else if command == "threads" && body.is_null() {
                        body = json!({"threads": [{"id": 1, "name": "main"}]});
                    }
                    let reply = json!({"seq": seq, "type": "response", "command": command, "request_seq": msg["seq"],
                        "body": body, "success": true});
                    framing::write_message(&mut writer, reply.to_string().as_bytes()).await.unwrap();
                    seq += 1;
                    let event = match command {
                        "attach" => json!({"seq": seq, "type": "event", "event": "initialized"}),
                        "configurationDone" => json!({"seq": seq, "type": "event", "event": "stopped",
                            "body": {"threadId": 1, "reason": "breakpoint", "allThreadsStopped": true}}),
                        "disconnect" => break,
                        _ => continue,
                    };
                    framing::write_message(&mut writer, event.to_string().as_bytes()).await.unwrap();
                    seq += 1;
                }
            });
            let owner = SessionOwner::new(w.to_string(), host.project(&w)?.sink.clone());
            host.debugger.start_over(io, "Scripted".into(), "fixture".into(), json!({}), owner, None).await
        })
    });
    rig.cx.update(|_, cx| {
        cx.spawn(async move |_| {
            task.await.unwrap();
        })
        .detach()
    });
    rx
}
