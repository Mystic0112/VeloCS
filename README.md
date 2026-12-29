# VeloCS

Companion e otimizador de Counter-Strike 2, nativo para Windows, em Rust + Slint.

> Em desenvolvimento. O app tem medição de FPS com benchmark, perfis de configuração com importação de mira, notícias, rankings e integração de clips com o OBS. Os ajustes no jogo e a integração de clips ainda não foram validados com CS2 e OBS reais.

## Rodar

Requer Rust estável com o toolchain MSVC.

```powershell
cargo run -p csclient-app
```

Sem `resources/build_info.json` ao lado do executável, o app roda no canal `dev` e guarda os dados em `%APPDATA%\csclient_dev`. A variável `USER_DATA_DIR` troca a pasta base e `RUST_LOG` ajusta o log.

## Crates

| Crate | Papel |
|---|---|
| `app` | Janela Slint, navegação e instância única |
| `core` | Build info, pastas, log, deep links e acesso restrito a arquivos |
| `store` | SQLite, feature flags e valores observáveis |
| `native` | Clientes dos named pipes do serviço, helper e recorder |
| `steam` | Steam e CS2: VDF, cfg e launch options |
| `backend` | Login via OAuth, desligado nesta versão |
| `community` | Notícias e rankings com cache local |
| `clips` | Integração com OBS e biblioteca de clips |

## Testes

```powershell
cargo test --workspace
```
