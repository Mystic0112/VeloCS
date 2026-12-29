# VeloCS

Companion e otimizador de Counter-Strike 2, nativo para Windows, em Rust + Slint.

> Em desenvolvimento. Hoje há a janela, a navegação, a base do núcleo e a tela FPS+, que só lê o estado e mede o FPS com o mapa público [CS2 FPS BENCHMARK DUST2](https://steamcommunity.com/sharedfiles/filedetails/?id=3240880604), de Angel; as outras telas ainda são provisórias.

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
| `backend` | Reservado para o cliente HTTP |

## Testes

```powershell
cargo test --workspace
```
