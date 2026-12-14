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
