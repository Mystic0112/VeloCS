//! Cliente genérico de named pipe com JSON por linha.
//!
//! Protocolo: `{"id":uuid,"method","params"}\n` vira `{"id","result"}` ou
//! `{"id","error":{code,message}}`; o servidor também empurra `{"event","data"}`.
//!
//! Chamadas nunca são reenviadas: se o pipe cai, a chamada pendente falha com
//! [`ClientError::ConnectionLost`] porque ela pode já ter sido aplicada (undervolt,
//! reboot). Quem chama decide se repete.

use std::{collections::HashMap, io, time::Duration};

use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, ReadHalf, split},
    net::windows::named_pipe::{ClientOptions, NamedPipeClient},
    pin, select,
    sync::{broadcast, mpsc, oneshot, watch},
    time::{sleep, timeout},
};
use tracing::{debug, warn};
use uuid::Uuid;

pub const SERVICE_PIPE: &str = r"\\.\pipe\csclient-service";
pub const HELPER_PIPE: &str = r"\\.\pipe\csclient-helper";
pub const RECORDER_PIPE: &str = r"\\.\pipe\csclient-recorder";

// Códigos do Win32; evita puxar a crate `windows` só por duas constantes.
const ERROR_FILE_NOT_FOUND: i32 = 2;
const ERROR_PIPE_BUSY: i32 = 231;
/// Com todas as instâncias do servidor ocupadas, o Windows manda esperar e tentar de novo.
const BUSY_RETRIES: u32 = 10;
const BUSY_DELAY: Duration = Duration::from_millis(50);

#[derive(Debug, Clone)]
pub struct Options {
    /// Tamanho máximo de uma linha recebida. Acima disso a conexão é derrubada.
    pub max_line_bytes: usize,
    pub backoff_initial: Duration,
    pub backoff_max: Duration,
    /// Eventos que um assinante lento pode acumular antes de perder os mais antigos.
    pub events_capacity: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            max_line_bytes: 1024 * 1024,
            backoff_initial: Duration::from_millis(100),
            backoff_max: Duration::from_secs(5),
            events_capacity: 256,
        }
    }
}

/// Mensagem `{"event","data"}` empurrada pelo servidor.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub name: String,
    pub data: Value,
}

/// Erro devolvido pelo servidor em `{"error":{code,message}}`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("[{code}] {message}")]
pub struct RpcError {
    pub code: String,
    pub message: String,
}

impl RpcError {
    /// O serviço instalado é mais antigo que o método chamado.
    pub fn is_method_not_found(&self) -> bool {
        self.code.contains("METHOD_NOT_FOUND") || self.message.contains("METHOD_NOT_FOUND")
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// O pipe não existe: o processo do outro lado não está rodando (ou o serviço não
    /// foi instalado). A UI usa isto para mostrar "serviço necessário".
    #[error("o pipe {name} não existe")]
    PipeNotFound { name: String },
    #[error("falha ao abrir o pipe: {source}")]
    Io { source: io::Error },
    /// Sem conexão no momento. A chamada não foi enviada.
    #[error("sem conexão com o pipe")]
    NotConnected,
    /// O pipe caiu com a chamada em andamento. Ela pode ter sido aplicada ou não.
    #[error("a conexão caiu com a chamada em andamento; o resultado é desconhecido")]
    ConnectionLost,
    /// Passou o prazo sem resposta. A chamada pode ter sido aplicada depois.
    #[error("o método {method} não respondeu em {after:?}")]
    Timeout { method: String, after: Duration },
    #[error(transparent)]
    Rpc(#[from] RpcError),
    #[error("não foi possível serializar os parâmetros: {source}")]
    Encode { source: serde_json::Error },
    #[error("resposta de {method} fora do formato esperado: {source}")]
    Decode {
        method: String,
        source: serde_json::Error,
    },
    /// O cliente foi encerrado.
    #[error("o cliente foi encerrado")]
    Closed,
}

impl ClientError {
    pub fn is_pipe_not_found(&self) -> bool {
        matches!(self, Self::PipeNotFound { .. })
    }

    pub fn is_method_not_found(&self) -> bool {
        matches!(self, Self::Rpc(e) if e.is_method_not_found())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connection {
    Connected,
    /// Caiu ou não conseguiu abrir; tentando de novo com backoff.
    Disconnected,
    /// A última tentativa não achou o pipe.
    PipeNotFound,
}

type Reply = oneshot::Sender<Result<Value, ClientError>>;

enum Command {
    Call {
        id: String,
        line: Vec<u8>,
        reply: Reply,
    },
    Cancel(String),
}

#[derive(Serialize)]
struct Request<'a, P: ?Sized> {
    id: &'a str,
    method: &'a str,
    params: &'a P,
}

/// Cliente de um pipe. Barato de clonar; o pipe fecha quando o último clone cai.
#[derive(Debug, Clone)]
pub struct PipeClient {
    commands: mpsc::UnboundedSender<Command>,
    events: broadcast::Sender<Event>,
    connection: watch::Receiver<Connection>,
}

impl PipeClient {
    /// Abre o pipe uma vez. Se o pipe não existe, falha com [`ClientError::PipeNotFound`];
    /// depois de conectado, as quedas são reconectadas sozinhas, com backoff.
    pub async fn connect(name: &str) -> Result<Self, ClientError> {
        Self::connect_with(name, Options::default()).await
    }

    pub async fn connect_with(name: &str, options: Options) -> Result<Self, ClientError> {
        let pipe = open(name).await?;
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (events, _) = broadcast::channel(options.events_capacity.max(1));
        let (state, connection) = watch::channel(Connection::Connected);
        let driver = Driver {
            name: name.to_owned(),
            options,
            commands: command_rx,
            events: events.clone(),
            state,
        };
        tokio::spawn(driver.run(pipe));
        Ok(Self {
            commands,
            events,
            connection,
        })
    }

    /// `timeout: None` espera para sempre (ou até o pipe cair).
    pub async fn call<P: Serialize + ?Sized>(
        &self,
        method: &str,
        params: &P,
        timeout_after: Option<Duration>,
    ) -> Result<Value, ClientError> {
        let id = Uuid::new_v4().to_string();
        let mut line = serde_json::to_vec(&Request {
            id: &id,
            method,
            params,
        })
        .map_err(|source| ClientError::Encode { source })?;
        line.push(b'\n');

        let (reply, response) = oneshot::channel();
        self.commands
            .send(Command::Call {
                id: id.clone(),
                line,
                reply,
            })
            .map_err(|_| ClientError::Closed)?;
        let mut waiting = Waiting {
            id,
            commands: &self.commands,
            answered: false,
        };

        let wait = async { response.await.unwrap_or(Err(ClientError::Closed)) };
        let result = match timeout_after {
            Some(after) => match timeout(after, wait).await {
                Ok(result) => result,
                Err(_) => {
                    return Err(ClientError::Timeout {
                        method: method.to_owned(),
                        after,
                    });
                }
            },
            None => wait.await,
        };
        waiting.answered = true;
        result
    }

    /// Como [`call`](Self::call), mas devolve só o campo `field` do resultado.
    /// Campo ausente conta como `null`.
    pub async fn call_field<P: Serialize + ?Sized, R: DeserializeOwned>(
        &self,
        method: &str,
        params: &P,
        timeout_after: Option<Duration>,
        field: &str,
    ) -> Result<R, ClientError> {
        let mut result = self.call(method, params, timeout_after).await?;
        let value = result
            .get_mut(field)
            .map(Value::take)
            .unwrap_or(Value::Null);
        serde_json::from_value(value).map_err(|source| ClientError::Decode {
            method: method.to_owned(),
            source,
        })
    }

    /// Como [`call`](Self::call), mas decodifica o resultado inteiro.
    pub async fn call_as<P: Serialize + ?Sized, R: DeserializeOwned>(
        &self,
        method: &str,
        params: &P,
        timeout_after: Option<Duration>,
    ) -> Result<R, ClientError> {
        let result = self.call(method, params, timeout_after).await?;
        serde_json::from_value(result).map_err(|source| ClientError::Decode {
            method: method.to_owned(),
            source,
        })
    }

    /// Cada assinante recebe todos os eventos a partir do momento em que assina. Se ele
    /// demorar mais que `events_capacity` eventos, o `recv` avisa quantos perdeu.
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    pub fn is_connected(&self) -> bool {
        *self.connection.borrow() == Connection::Connected
    }

    /// Estado da conexão, para a UI reagir a quedas e reconexões.
    pub fn connection(&self) -> watch::Receiver<Connection> {
        self.connection.clone()
    }
}

/// Se a chamada for abandonada (timeout ou future descartada), tira o id da fila de
/// pendentes; uma resposta tardia é ignorada.
struct Waiting<'a> {
    id: String,
    commands: &'a mpsc::UnboundedSender<Command>,
    answered: bool,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        if !self.answered {
            let _ = self
                .commands
                .send(Command::Cancel(std::mem::take(&mut self.id)));
        }
    }
}

async fn open(name: &str) -> Result<NamedPipeClient, ClientError> {
    let mut attempt = 1;
    loop {
        match ClientOptions::new().open(name) {
            Ok(pipe) => return Ok(pipe),
            Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND) => {
                return Err(ClientError::PipeNotFound {
                    name: name.to_owned(),
                });
            }
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && attempt < BUSY_RETRIES => {
                attempt += 1;
                sleep(BUSY_DELAY).await;
            }
            Err(source) => return Err(ClientError::Io { source }),
        }
    }
}

#[derive(Clone, Copy)]
enum Ended {
    Shutdown,
    Lost,
}

struct Driver {
    name: String,
    options: Options,
    commands: mpsc::UnboundedReceiver<Command>,
    events: broadcast::Sender<Event>,
    state: watch::Sender<Connection>,
}

impl Driver {
    async fn run(mut self, first: NamedPipeClient) {
        let mut pipe = first;
        loop {
            self.state.send_replace(Connection::Connected);
            if let Ended::Shutdown = self.session(pipe).await {
                return;
            }
            self.state.send_replace(Connection::Disconnected);
            match self.reconnect().await {
                Some(next) => pipe = next,
                None => return,
            }
        }
    }

    /// `None` quando todos os clones do cliente já caíram.
    async fn reconnect(&mut self) -> Option<NamedPipeClient> {
        let mut delay = self.options.backoff_initial;
        loop {
            // Durante a espera as chamadas falham na hora, em vez de ficarem na fila.
            let wait = sleep(delay);
            pin!(wait);
            loop {
                select! {
                    () = &mut wait => break,
                    command = self.commands.recv() => self.reject(command?),
                }
            }
            match open(&self.name).await {
                Ok(pipe) => return Some(pipe),
                Err(e) => {
                    debug!("reconexão a {} falhou: {e}", self.name);
                    let state = if e.is_pipe_not_found() {
                        Connection::PipeNotFound
                    } else {
                        Connection::Disconnected
                    };
                    self.state.send_replace(state);
                    delay = (delay * 2).min(self.options.backoff_max);
                }
            }
        }
    }

    fn reject(&self, command: Command) {
        if let Command::Call { reply, .. } = command {
            let error = if *self.state.borrow() == Connection::PipeNotFound {
                ClientError::PipeNotFound {
                    name: self.name.clone(),
                }
            } else {
                ClientError::NotConnected
            };
            let _ = reply.send(Err(error));
        }
    }

    async fn session(&mut self, pipe: NamedPipeClient) -> Ended {
        let (read, mut write) = split(pipe);
        let mut lines = Lines::new(read, self.options.max_line_bytes);
        let mut pending: HashMap<String, Reply> = HashMap::new();

        let ended = loop {
            select! {
                command = self.commands.recv() => match command {
                    None => break Ended::Shutdown,
                    Some(Command::Cancel(id)) => {
                        pending.remove(&id);
                    }
                    Some(Command::Call { id, line, reply }) => {
                        // Quem chamou já desistiu enquanto ela estava na fila: não aplicar.
                        if reply.is_closed() {
                            continue;
                        }
                        let sent = write.write_all(&line).await;
                        match sent {
                            Ok(()) => {
                                pending.insert(id, reply);
                            }
                            Err(e) => {
                                warn!("escrita no pipe {} falhou: {e}", self.name);
                                let _ = reply.send(Err(ClientError::ConnectionLost));
                                break Ended::Lost;
                            }
                        }
                    }
                },
                line = lines.next() => match line {
                    Ok(Some(line)) => self.dispatch(&line, &mut pending),
                    Ok(None) => {
                        debug!("o pipe {} foi fechado pelo outro lado", self.name);
                        break Ended::Lost;
                    }
                    Err(e) => {
                        warn!("leitura do pipe {} falhou: {e}", self.name);
                        break Ended::Lost;
                    }
                },
            }
        };

        // Nenhuma chamada ainda sem resposta é reenviada.
        for (_, reply) in pending {
            let _ = reply.send(Err(match ended {
                Ended::Shutdown => ClientError::Closed,
                Ended::Lost => ClientError::ConnectionLost,
            }));
        }
        ended
    }

    fn dispatch(&self, line: &[u8], pending: &mut HashMap<String, Reply>) {
        if line.trim_ascii().is_empty() {
            return;
        }
        let Ok(Value::Object(mut message)) = serde_json::from_slice(line) else {
            warn!("linha inválida em {}; ignorada", self.name);
            return;
        };
        if let Some(name) = message.remove("event") {
            let Value::String(name) = name else {
                warn!("evento sem nome em {}; ignorado", self.name);
                return;
            };
            let data = message.remove("data").unwrap_or_default();
            // Sem assinantes o envio falha, e tudo bem.
            let _ = self.events.send(Event { name, data });
            return;
        }
        let Some(id) = message.get("id").and_then(Value::as_str) else {
            return;
        };
        // Sem entrada: a chamada estourou o prazo ou foi abandonada.
        let Some(reply) = pending.remove(id) else {
            return;
        };
        let outcome = match message.get_mut("error").map(Value::take) {
            Some(error) if !error.is_null() => Err(ClientError::Rpc(parse_rpc_error(&error))),
            _ => Ok(message
                .get_mut("result")
                .map(Value::take)
                .unwrap_or_default()),
        };
        let _ = reply.send(outcome);
    }
}

fn parse_rpc_error(error: &Value) -> RpcError {
    // O código pode vir como texto ou número; a mensagem, como texto.
    let text = |key: &str| match error.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    };
    RpcError {
        code: text("code"),
        message: text("message"),
    }
}

/// Leitor de linhas com teto de tamanho. `next` pode ser cancelado no `select!` sem
/// perder bytes, porque o que já chegou fica em `buffer`.
struct Lines {
    read: ReadHalf<NamedPipeClient>,
    buffer: Vec<u8>,
    scanned: usize,
    max: usize,
}

impl Lines {
    fn new(read: ReadHalf<NamedPipeClient>, max: usize) -> Self {
        Self {
            read,
            buffer: Vec::new(),
            scanned: 0,
            max,
        }
    }

    /// `Ok(None)` quando o outro lado fechou; uma linha parcial no fim é descartada.
    async fn next(&mut self) -> io::Result<Option<Vec<u8>>> {
        loop {
            if let Some(offset) = self.buffer[self.scanned..].iter().position(|b| *b == b'\n') {
                let end = self.scanned + offset;
                self.scanned = 0;
                let mut line: Vec<u8> = self.buffer.drain(..=end).collect();
                line.pop();
                if line.len() > self.max {
                    return Err(too_long(self.max));
                }
                return Ok(Some(line));
            }
            self.scanned = self.buffer.len();
            if self.buffer.len() > self.max {
                return Err(too_long(self.max));
            }
            if self.read.read_buf(&mut self.buffer).await? == 0 {
                return Ok(None);
            }
        }
    }
}

fn too_long(max: usize) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("linha acima do limite de {max} bytes"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{FakeServer, unique_pipe};
    use std::sync::LazyLock;

    use serde_json::json;

    /// Params vazios (`{}`) que vivem tempo suficiente para o `join!`.
    static EMPTY: LazyLock<Value> = LazyLock::new(|| json!({}));

    fn fast() -> Options {
        Options {
            backoff_initial: Duration::from_millis(10),
            backoff_max: Duration::from_millis(40),
            ..Options::default()
        }
    }

    async fn connected(label: &str) -> (PipeClient, FakeServer, crate::test_support::FakeConn) {
        let mut server = FakeServer::new(label);
        let client = PipeClient::connect_with(&server.name, fast())
            .await
            .unwrap();
        let conn = server.accept().await;
        (client, server, conn)
    }

    async fn wait_for(client: &PipeClient, wanted: Connection) {
        let mut state = client.connection();
        timeout(Duration::from_secs(5), state.wait_for(|s| *s == wanted))
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn sends_one_json_line_per_call() {
        let (client, _server, mut conn) = connected("wire").await;
        let params = json!({"hive": "HKLM"});
        let call = client.call("registry.getValue", &params, None);
        let (result, request) = tokio::join!(call, async {
            let raw = conn.recv_raw().await;
            let request: Value = serde_json::from_str(&raw).unwrap();
            conn.send(&json!({"id": request["id"], "result": {"value": "1"}}))
                .await;
            (raw, request)
        });
        assert_eq!(result.unwrap(), json!({"value": "1"}));
        let (raw, request) = request;
        assert!(!raw.contains('\n'));
        assert_eq!(request["method"], "registry.getValue");
        assert_eq!(request["params"], json!({"hive": "HKLM"}));
        let id = request["id"].as_str().unwrap();
        assert_eq!(Uuid::parse_str(id).unwrap().get_version_num(), 4);
        assert_eq!(request.as_object().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn correlates_out_of_order_responses_by_id() {
        let (client, _server, mut conn) = connected("order").await;
        let (a, b, c, ()) = tokio::join!(
            client.call("a", &*EMPTY, None),
            client.call("b", &*EMPTY, None),
            client.call("c", &*EMPTY, None),
            async {
                let mut requests = vec![conn.recv().await, conn.recv().await, conn.recv().await];
                requests.reverse();
                for request in requests {
                    let method = request["method"].as_str().unwrap().to_owned();
                    conn.send(&json!({"id": request["id"], "result": method}))
                        .await;
                }
            }
        );
        assert_eq!(a.unwrap(), json!("a"));
        assert_eq!(b.unwrap(), json!("b"));
        assert_eq!(c.unwrap(), json!("c"));
    }

    #[tokio::test]
    async fn rpc_errors_keep_code_and_message() {
        let (client, _server, mut conn) = connected("rpcerr").await;
        let (result, ()) = tokio::join!(client.call("x", &*EMPTY, None), async {
            let request = conn.recv().await;
            conn.send(&json!({"id": request["id"], "error": {"code": "METHOD_NOT_FOUND", "message": "no such method"}}))
                .await;
        });
        let error = result.unwrap_err();
        assert!(error.is_method_not_found());
        let ClientError::Rpc(rpc) = &error else {
            panic!("esperava Rpc, veio {error:?}");
        };
        assert_eq!(rpc.code, "METHOD_NOT_FOUND");
        assert_eq!(rpc.message, "no such method");
        assert_eq!(error.to_string(), "[METHOD_NOT_FOUND] no such method");
    }

    #[tokio::test]
    async fn numeric_error_code_becomes_text() {
        let (client, _server, mut conn) = connected("numcode").await;
        let (result, ()) = tokio::join!(client.call("x", &*EMPTY, None), async {
            let request = conn.recv().await;
            conn.send(&json!({"id": request["id"], "error": {"code": 7, "message": "m"}}))
                .await;
        });
        let ClientError::Rpc(rpc) = result.unwrap_err() else {
            panic!("esperava Rpc");
        };
        assert_eq!(rpc.code, "7");
    }

    #[tokio::test]
    async fn events_reach_every_subscriber_and_do_not_resolve_calls() {
        let (client, _server, mut conn) = connected("events").await;
        let mut first = client.subscribe();
        let mut second = client.subscribe();
        conn.send(&json!({"event": "nvTuning.state", "data": {"phase": "idle"}}))
            .await;
        conn.send(&json!({"event": "bare"})).await;
        for rx in [&mut first, &mut second] {
            let event = rx.recv().await.unwrap();
            assert_eq!(event.name, "nvTuning.state");
            assert_eq!(event.data, json!({"phase": "idle"}));
            let event = rx.recv().await.unwrap();
            assert_eq!((event.name.as_str(), event.data), ("bare", Value::Null));
        }
    }

    #[tokio::test]
    async fn event_with_an_id_is_still_an_event() {
        let (client, _server, mut conn) = connected("eventid").await;
        let mut events = client.subscribe();
        let (result, ()) = tokio::join!(
            timeout(Duration::from_millis(150), client.call("x", &*EMPTY, None)),
            async {
                let request = conn.recv().await;
                conn.send(&json!({"id": request["id"], "event": "e", "data": 1}))
                    .await;
            }
        );
        assert!(
            result.is_err(),
            "a chamada não deve ser resolvida por evento"
        );
        assert_eq!(events.recv().await.unwrap().name, "e");
    }

    #[tokio::test]
    async fn garbage_and_blank_lines_are_ignored() {
        let (client, _server, mut conn) = connected("garbage").await;
        let (result, ()) = tokio::join!(client.call("x", &*EMPTY, None), async {
            let request = conn.recv().await;
            conn.send_raw(b"\nnot json\n[1,2]\n{\"id\":5,\"result\":1}\n   \n")
                .await;
            conn.send(&json!({"id": "desconhecido", "result": 1})).await;
            conn.send(&json!({"id": request["id"], "result": "ok"}))
                .await;
        });
        assert_eq!(result.unwrap(), json!("ok"));
    }

    #[tokio::test]
    async fn times_out_and_ignores_the_late_response() {
        let (client, _server, mut conn) = connected("timeout").await;
        let slow = Duration::from_millis(50);
        let (result, late) = tokio::join!(client.call("slow", &*EMPTY, Some(slow)), async {
            conn.recv().await
        });
        match result.unwrap_err() {
            ClientError::Timeout { method, after } => {
                assert_eq!((method.as_str(), after), ("slow", slow));
            }
            other => panic!("esperava Timeout, veio {other:?}"),
        }
        // A resposta tardia não atrapalha a chamada seguinte.
        conn.send(&json!({"id": late["id"], "result": "tarde"}))
            .await;
        let (result, ()) = tokio::join!(client.call("next", &*EMPTY, None), async {
            let request = conn.recv().await;
            conn.send(&json!({"id": request["id"], "result": "agora"}))
                .await;
        });
        assert_eq!(result.unwrap(), json!("agora"));
    }

    #[tokio::test]
    async fn pending_calls_fail_when_the_pipe_drops_and_are_not_resent() {
        let mut server = FakeServer::new("drop");
        let client = PipeClient::connect_with(&server.name, fast())
            .await
            .unwrap();
        let mut conn = server.accept().await;

        let reboot = json!({"delaySecs": 10});
        let (first, second, ()) = tokio::join!(
            client.call("reboot", &reboot, None),
            client.call("other", &*EMPTY, None),
            async {
                conn.recv().await;
                conn.recv().await;
                // Cai sem responder nenhuma das duas.
                drop(conn);
            }
        );
        assert!(matches!(first, Err(ClientError::ConnectionLost)));
        assert!(matches!(second, Err(ClientError::ConnectionLost)));

        // Reconecta sozinho e não reenvia nada da conexão antiga.
        let mut conn = server.accept().await;
        wait_for(&client, Connection::Connected).await;
        let silence = timeout(Duration::from_millis(200), conn.recv_raw()).await;
        assert!(silence.is_err(), "nada deveria ser reenviado");

        let (result, ()) = tokio::join!(client.call("ping", &*EMPTY, None), async {
            let request = conn.recv().await;
            assert_eq!(request["method"], "ping");
            conn.send(&json!({"id": request["id"], "result": null}))
                .await;
        });
        assert_eq!(result.unwrap(), Value::Null);
    }

    #[tokio::test]
    async fn calls_fail_immediately_while_disconnected() {
        let mut server = FakeServer::new("offline");
        let slow_backoff = Options {
            backoff_initial: Duration::from_secs(30),
            ..Options::default()
        };
        let client = PipeClient::connect_with(&server.name, slow_backoff)
            .await
            .unwrap();
        drop(server.accept().await);
        wait_for(&client, Connection::Disconnected).await;
        assert!(!client.is_connected());

        let started = std::time::Instant::now();
        let result = client.call("x", &*EMPTY, None).await;
        assert!(matches!(result, Err(ClientError::NotConnected)));
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[tokio::test]
    async fn missing_pipe_is_a_distinct_error_on_connect() {
        let name = unique_pipe("missing");
        let error = PipeClient::connect(&name).await.unwrap_err();
        assert!(error.is_pipe_not_found(), "veio {error:?}");
    }

    #[tokio::test]
    async fn reconnects_after_the_server_disappears_and_returns() {
        let mut server = FakeServer::new("revive");
        let name = server.name.clone();
        let client = PipeClient::connect_with(&name, fast()).await.unwrap();
        drop(server.accept().await);
        drop(server);

        wait_for(&client, Connection::PipeNotFound).await;
        let result = client.call("x", &*EMPTY, None).await;
        assert!(result.unwrap_err().is_pipe_not_found());

        let mut server = FakeServer::with_name(name);
        let mut conn = server.accept().await;
        wait_for(&client, Connection::Connected).await;
        let (result, ()) = tokio::join!(client.call("x", &*EMPTY, None), async {
            let request = conn.recv().await;
            conn.send(&json!({"id": request["id"], "result": 1})).await;
        });
        assert_eq!(result.unwrap(), json!(1));
    }

    #[tokio::test]
    async fn oversized_line_drops_the_connection() {
        let mut server = FakeServer::new("oversize");
        let options = Options {
            max_line_bytes: 64,
            ..fast()
        };
        let client = PipeClient::connect_with(&server.name, options)
            .await
            .unwrap();
        let mut conn = server.accept().await;

        let (result, ()) = tokio::join!(client.call("x", &*EMPTY, None), async {
            conn.recv().await;
            let mut huge = vec![b'a'; 1000];
            huge.push(b'\n');
            conn.send_raw(&huge).await;
        });
        assert!(matches!(result, Err(ClientError::ConnectionLost)));

        let mut conn = server.accept().await;
        wait_for(&client, Connection::Connected).await;
        let (result, ()) = tokio::join!(client.call("x", &*EMPTY, None), async {
            let request = conn.recv().await;
            conn.send(&json!({"id": request["id"], "result": 1})).await;
        });
        assert_eq!(result.unwrap(), json!(1));
    }

    #[tokio::test]
    async fn a_line_at_the_limit_is_accepted() {
        let mut server = FakeServer::new("atlimit");
        let options = Options {
            max_line_bytes: 100,
            ..fast()
        };
        let client = PipeClient::connect_with(&server.name, options)
            .await
            .unwrap();
        let mut conn = server.accept().await;
        let (result, padding) = tokio::join!(client.call("x", &*EMPTY, None), async {
            let request = conn.recv().await;
            let prefix = format!(r#"{{"id":"{}","result":""#, request["id"].as_str().unwrap());
            let padding = 100 - prefix.len() - 2;
            let line = format!("{prefix}{}\"}}", "a".repeat(padding));
            assert_eq!(line.len(), 100);
            conn.send_raw(format!("{line}\n").as_bytes()).await;
            padding
        });
        assert_eq!(result.unwrap(), json!("a".repeat(padding)));
    }

    #[tokio::test]
    async fn dropping_the_client_closes_the_pipe() {
        let (client, _server, mut conn) = connected("close").await;
        drop(client);
        assert_eq!(
            timeout(Duration::from_secs(5), conn.recv_eof()).await,
            Ok(())
        );
    }

    #[tokio::test]
    async fn call_abandoned_in_the_queue_is_never_sent() {
        let (client, _server, mut conn) = connected("abandoned").await;
        // Enfileira e desiste sem ceder a thread, antes de a tarefa do pipe rodar.
        select! {
            biased;
            _ = client.call("system.reboot", &*EMPTY, None) => panic!("não deveria responder"),
            () = std::future::ready(()) => {}
        }

        let next = client.call("ping", &*EMPTY, None);
        let (result, ()) = tokio::join!(next, async {
            let request = conn.recv().await;
            assert_eq!(request["method"], "ping");
            conn.send(&json!({"id": request["id"], "result": true}))
                .await;
        });
        assert_eq!(result.unwrap(), json!(true));
    }
}
