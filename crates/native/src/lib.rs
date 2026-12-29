//! Clientes dos named pipes do serviço, helper e recorder (EP-2).
//!
//! Só Windows: usa `tokio::net::windows::named_pipe`. O cliente genérico fica em
//! [`pipe`]; [`service`], [`helper`] e [`recorder`] dão métodos tipados por cima dele.
//! Instalar ou elevar o serviço (T2.5) não está aqui: este crate só informa, via
//! [`ClientError::PipeNotFound`], que o pipe não existe.

pub mod helper;
pub mod pipe;
pub mod recorder;
pub mod service;
pub mod snapshot;

#[cfg(test)]
mod test_support;

pub use helper::HelperClient;
pub use pipe::{
    ClientError, Connection, Event, HELPER_PIPE, Options, PipeClient, RECORDER_PIPE, RpcError,
    SERVICE_PIPE,
};
pub use recorder::RecorderClient;
pub use service::ServiceClient;
