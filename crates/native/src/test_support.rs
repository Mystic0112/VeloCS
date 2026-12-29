//! Servidor falso para os testes. Cada teste usa um nome de pipe próprio (processo +
//! contador), então nada aqui encosta nos pipes reais do CSClient.

use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::Value;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, ReadHalf, WriteHalf, split},
    net::windows::named_pipe::{NamedPipeServer, ServerOptions},
};

static COUNTER: AtomicU32 = AtomicU32::new(0);

pub fn unique_pipe(label: &str) -> String {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!(
        r"\\.\pipe\csclient-native-test-{label}-{}-{n}",
        std::process::id()
    )
}

pub struct FakeServer {
    pub name: String,
    next: NamedPipeServer,
}

impl FakeServer {
    pub fn new(label: &str) -> Self {
        Self::with_name(unique_pipe(label))
    }

    pub fn with_name(name: String) -> Self {
        let next = ServerOptions::new()
            .first_pipe_instance(true)
            .create(&name)
            .unwrap();
        Self { name, next }
    }

    /// Espera um cliente. A instância seguinte já nasce aqui, para o nome não sumir
    /// entre uma conexão e outra.
    pub async fn accept(&mut self) -> FakeConn {
        self.next.connect().await.unwrap();
        let following = ServerOptions::new().create(&self.name).unwrap();
        let server = std::mem::replace(&mut self.next, following);
        let (read, write) = split(server);
        FakeConn {
            read: BufReader::new(read),
            write,
        }
    }
}

pub struct FakeConn {
    read: BufReader<ReadHalf<NamedPipeServer>>,
    write: WriteHalf<NamedPipeServer>,
}

impl FakeConn {
    /// Próxima linha enviada pelo cliente, sem o `\n`.
    pub async fn recv_raw(&mut self) -> String {
        let mut line = String::new();
        let n = self.read.read_line(&mut line).await.unwrap();
        assert!(n > 0, "o cliente fechou o pipe");
        line.pop();
        line
    }

    pub async fn recv(&mut self) -> Value {
        serde_json::from_str(&self.recv_raw().await).unwrap()
    }

    /// Espera o cliente fechar o pipe.
    pub async fn recv_eof(&mut self) {
        let mut byte = [0u8; 1];
        // Fechar o pipe aparece como fim de arquivo ou como pipe quebrado.
        let _ = self.read.read(&mut byte).await;
    }

    pub async fn send(&mut self, message: &Value) {
        let mut line = serde_json::to_vec(message).unwrap();
        line.push(b'\n');
        self.send_raw(&line).await;
    }

    pub async fn send_raw(&mut self, bytes: &[u8]) {
        self.write.write_all(bytes).await.unwrap();
        self.write.flush().await.unwrap();
    }
}

/// Faz `call` e o lado do servidor rodarem juntos: o servidor confere método e params
/// do pedido e responde com `reply`.
pub async fn exchange<T>(
    conn: &mut FakeConn,
    call: impl Future<Output = T>,
    method: &str,
    params: Value,
    reply: Value,
) -> T {
    let (out, ()) = tokio::join!(call, async {
        let request = conn.recv().await;
        assert_eq!(request["method"], method, "método");
        assert_eq!(request["params"], params, "params de {method}");
        assert!(request["id"].is_string());
        conn.send(&serde_json::json!({"id": request["id"], "result": reply}))
            .await;
    });
    out
}
