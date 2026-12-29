//! Instância única. O named pipe serve de trava e de canal para repassar o pedido
//! de abertura de uma segunda instância.

use std::{env, io, os::windows::io::AsRawHandle, time::Duration};

use anyhow::{Context, Result, bail};
use csclient_core::launch::Launch;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::windows::named_pipe::{ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions},
    time::{sleep, timeout},
};
use tracing::warn;
use windows::Win32::{
    Foundation::{ERROR_ACCESS_DENIED, HANDLE},
    System::Pipes::GetNamedPipeServerProcessId,
    UI::WindowsAndMessaging::AllowSetForegroundWindow,
};

const MAX_MESSAGE: u64 = 8 * 1024;
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);
const RETRY_DELAY: Duration = Duration::from_millis(100);
const ATTEMPTS: u32 = 20;
const ACK: u8 = b'+';

pub enum Instance {
    First(NamedPipeServer),
    Forwarded,
}

/// O nome inclui o usuário porque os pipes são visíveis em toda a máquina.
pub fn pipe_name(app: &str) -> String {
    let user = env::var("USERNAME").unwrap_or_default();
    format!(r"\\.\pipe\{app}-rs-instance-{user}")
}

/// Vira a primeira instância ou entrega `launch` à que já está aberta. Tenta de novo por
/// um tempo curto, porque a outra instância pode estar encerrando ou ocupada.
pub async fn acquire(name: &str, launch: &Launch) -> Result<Instance> {
    let mut last_error = None;
    for _ in 0..ATTEMPTS {
        match ServerOptions::new().first_pipe_instance(true).create(name) {
            Ok(server) => return Ok(Instance::First(server)),
            Err(e) if is_access_denied(&e) => {}
            Err(e) => return Err(e).context("criar o pipe de instância única"),
        }
        match timeout(REPLY_TIMEOUT, forward(name, launch)).await {
            Ok(Ok(())) => return Ok(Instance::Forwarded),
            Ok(Err(e)) => last_error = Some(e),
            Err(_) => bail!("a instância aberta não respondeu"),
        }
        sleep(RETRY_DELAY).await;
    }
    Err(last_error.context("sem resposta")?).context("falar com a instância aberta")
}

fn is_access_denied(e: &io::Error) -> bool {
    e.raw_os_error() == Some(ERROR_ACCESS_DENIED.0 as i32)
}

async fn forward(name: &str, launch: &Launch) -> io::Result<()> {
    let mut client = ClientOptions::new().open(name)?;
    allow_foreground(&client);
    let mut message = serde_json::to_vec(launch)?;
    message.push(b'\n');
    client.write_all(&message).await?;
    match client.read_u8().await? {
        ACK => Ok(()),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

/// O Windows só deixa a outra instância vir para a frente se este processo, que o usuário
/// acabou de abrir, ceder o direito.
fn allow_foreground(client: &NamedPipeClient) {
    let mut pid = 0;
    // SAFETY: o handle é válido enquanto `client` existir e `pid` vive durante a chamada.
    let result = unsafe {
        GetNamedPipeServerProcessId(HANDLE(client.as_raw_handle()), &mut pid)
            .and_then(|()| AllowSetForegroundWindow(pid))
    };
    if let Err(e) = result {
        warn!("não foi possível ceder o primeiro plano: {e}");
    }
}

pub async fn serve(
    mut server: NamedPipeServer,
    name: String,
    on_launch: impl Fn(Launch) + Send + 'static,
) {
    loop {
        if let Err(e) = server.connect().await {
            warn!("conexão de outra instância falhou: {e}");
            // Sem isto o pipe continua preso ao cliente que já saiu.
            let _ = server.disconnect();
            sleep(RETRY_DELAY).await;
            continue;
        }
        // O próximo pipe nasce antes de soltar o atual, para o nome nunca ficar livre.
        let next = loop {
            match ServerOptions::new().create(&name) {
                Ok(next) => break next,
                Err(e) => {
                    warn!("não foi possível recriar o pipe de instância: {e}");
                    sleep(RETRY_DELAY).await;
                }
            }
        };
        match timeout(REPLY_TIMEOUT, receive(&mut server)).await {
            Ok(Ok(launch)) => on_launch(launch),
            Ok(Err(e)) => warn!("pedido inválido de outra instância: {e}"),
            Err(_) => warn!("outra instância conectou e não enviou nada"),
        }
        server = next;
    }
}

async fn receive(server: &mut NamedPipeServer) -> io::Result<Launch> {
    let mut line = String::new();
    BufReader::new(&mut *server)
        .take(MAX_MESSAGE)
        .read_line(&mut line)
        .await?;
    let launch = serde_json::from_str(&line)?;
    server.write_u8(ACK).await?;
    server.flush().await?;
    // Espera o outro lado fechar: soltar o pipe antes descartaria a confirmação.
    let _ = server.read_u8().await;
    Ok(launch)
}

#[cfg(test)]
mod tests {
    use tokio::sync::mpsc;

    use super::*;

    fn test_pipe(test: &str) -> String {
        pipe_name(&format!("csclient-test-{test}-{}", std::process::id()))
    }

    async fn start(name: &str) -> mpsc::UnboundedReceiver<Launch> {
        let Instance::First(server) = acquire(name, &Launch::default()).await.unwrap() else {
            panic!("deveria ser a primeira instância");
        };
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(serve(server, name.into(), move |l| tx.send(l).unwrap()));
        rx
    }

    #[tokio::test]
    async fn later_instances_forward_their_launch() {
        let name = test_pipe("forward");
        let mut rx = start(&name).await;
        for url in ["csclient://fps", "csclient://clips"] {
            let launch = Launch {
                url: Some(url.into()),
                background: false,
            };
            let result = acquire(&name, &launch).await.unwrap();
            assert!(matches!(result, Instance::Forwarded));
            assert_eq!(rx.recv().await, Some(launch));
        }
    }

    #[tokio::test]
    async fn survives_garbage_and_abrupt_disconnects() {
        let name = test_pipe("garbage");
        let mut rx = start(&name).await;
        drop(ClientOptions::new().open(&name).unwrap());
        let mut client = loop {
            match ClientOptions::new().open(&name) {
                Ok(client) => break client,
                Err(_) => sleep(Duration::from_millis(10)).await,
            }
        };
        client.write_all(b"lixo\n").await.unwrap();
        drop(client);

        let launch = Launch::default();
        assert!(matches!(
            acquire(&name, &launch).await.unwrap(),
            Instance::Forwarded
        ));
        assert_eq!(rx.recv().await, Some(launch));
    }

    #[tokio::test]
    async fn name_is_free_again_after_the_first_exits() {
        let name = test_pipe("release");
        let first = acquire(&name, &Launch::default()).await.unwrap();
        drop(first);
        assert!(matches!(
            acquire(&name, &Launch::default()).await.unwrap(),
            Instance::First(_)
        ));
    }
}
