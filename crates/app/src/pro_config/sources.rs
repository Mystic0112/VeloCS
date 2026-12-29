use csclient_steam::{
    locate,
    settings::{self, Settings, SettingsError},
};
use std::{path::PathBuf, rc::Rc};

trait Source {
    fn players(&self) -> Result<Vec<(u32, String)>, locate::LocateError>;
    fn read(&self, id: u32) -> Result<Settings, SettingsError>;
}

struct Local {
    base: PathBuf,
    active: Option<u32>,
}

impl Source for Local {
    fn players(&self) -> Result<Vec<(u32, String)>, locate::LocateError> {
        let mut users = locate::steam_users(&self.base)?;
        users.retain(|u| u.has_cs2_userdata);
        users.sort_by_key(|u| (Some(u.account_id) != self.active, !u.most_recent));
        Ok(users
            .into_iter()
            .map(|u| {
                (
                    u.account_id,
                    u.persona_name
                        .filter(|n| !n.trim().is_empty())
                        .unwrap_or_else(|| format!("Conta {}", u.account_id)),
                )
            })
            .collect())
    }

    fn read(&self, id: u32) -> Result<Settings, SettingsError> {
        let mut settings = settings::read(&locate::user_cs2_local_cfg_dir(&self.base, id))?;
        match csclient_steam::launch::read_launch_options(&locate::localconfig_path(&self.base, id))
        {
            Ok(options) => settings.mouse.launch_options = options,
            Err(error) => tracing::warn!("Opções de inicialização indisponíveis: {error}"),
        }
        Ok(settings)
    }
}

struct Examples;

impl Source for Examples {
    fn players(&self) -> Result<Vec<(u32, String)>, locate::LocateError> {
        Ok(vec![(0, "Exemplo A".into()), (1, "Exemplo B".into())])
    }

    fn read(&self, id: u32) -> Result<Settings, SettingsError> {
        let mut s = Settings::default();
        let first = id == 0;
        s.crosshair.cl_crosshairstyle = Some(if first { 4 } else { 3 });
        s.crosshair.cl_crosshair_length = Some(if first { 5. } else { 8. });
        s.crosshair.cl_crosshair_gap = Some(2.);
        s.crosshair.cl_crosshair_thickness = Some(1.5);
        s.crosshair.cl_crosshaircolor_r = Some(if first { 0 } else { 255 });
        s.crosshair.cl_crosshaircolor_g = Some(255);
        s.crosshair.cl_crosshaircolor_b = Some(if first { 255 } else { 0 });
        s.crosshair.cl_crosshairdot = Some(!first);
        s.viewmodel.viewmodel_fov = Some(if first { 60. } else { 68. });
        s.viewmodel.viewmodel_offset_x = Some(if first { 1. } else { 2.5 });
        s.viewmodel.cl_prefer_lefthanded = Some(!first);
        s.video.defaultres = Some(if first { 1920 } else { 1280 });
        s.video.defaultresheight = Some(if first { 1080 } else { 960 });
        s.video.refresh = Some(144.);
        s.hud.cl_hud_color = Some(if first { 3 } else { 5 });
        s.radar.cl_radar_scale = Some(if first { 0.5 } else { 0.7 });
        s.binds.insert(
            if first { "SPACE" } else { "MWHEELDOWN" }.into(),
            "+jump".into(),
        );
        s.mouse.sensitivity = Some(if first { 1.2 } else { 2. });
        Ok(s)
    }
}

pub struct Player {
    pub name: String,
    id: u32,
    pub is_local: bool,
    source: Rc<dyn Source>,
}

impl Player {
    pub fn read(&self) -> Result<Settings, SettingsError> {
        self.source.read(self.id)
    }
}

fn list(source: Rc<dyn Source>, is_local: bool) -> Result<Vec<Player>, locate::LocateError> {
    Ok(source
        .players()?
        .into_iter()
        .map(|(id, name)| Player {
            id,
            name,
            is_local,
            source: source.clone(),
        })
        .collect())
}

pub fn players() -> Vec<Player> {
    let mut players = locate::steam_base_dir()
        .and_then(|base| {
            list(
                Rc::new(Local {
                    base,
                    active: locate::active_process().ok().map(|a| a.active_user),
                }),
                true,
            )
        })
        .unwrap_or_else(|e| {
            tracing::warn!("Contas locais indisponíveis: {e}");
            Vec::new()
        });
    players.extend(examples());
    players
}

pub fn examples() -> Vec<Player> {
    list(Rc::new(Examples), false).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn reads_launch_options_from_the_same_temporary_account() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let cfg = locate::user_cs2_local_cfg_dir(base, 5);
        let config = locate::localconfig_path(base, 5);
        fs::create_dir_all(&cfg).unwrap();
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(
            cfg.join("cs2_user_convars_0_slot0.vcfg"),
            "config { convars { sensitivity 2.5 } }",
        )
        .unwrap();
        fs::write(&config, r#"UserLocalConfigStore { Software { Valve { Steam { apps { 730 { LaunchOptions "-novid -w 1280" } } } } } }"#).unwrap();
        let local = Local {
            base: base.into(),
            active: Some(5),
        };
        let settings = local.read(5).unwrap();
        assert_eq!(settings.mouse.sensitivity, Some(2.5));
        assert_eq!(
            settings.mouse.launch_options.as_deref(),
            Some("-novid -w 1280")
        );
    }

    #[test]
    fn active_then_recent_only_with_game_data() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        fs::create_dir(base.join("config")).unwrap();
        let mut users = String::from("users { ");
        for i in 1..=4 {
            let id = 76_561_197_960_265_728_u64 + i;
            users.push_str(&format!(
                "{id} {{ PersonaName Teste{i} MostRecent {} }} ",
                u8::from(i == 2)
            ));
            if i != 3 {
                fs::create_dir_all(locate::user_cs2_local_cfg_dir(base, i as u32)).unwrap();
            }
        }
        fs::write(base.join("config/loginusers.vdf"), users + "}").unwrap();
        let local = Local {
            base: base.into(),
            active: Some(4),
        };
        assert_eq!(
            local.players().unwrap(),
            vec![
                (4, "Teste4".into()),
                (2, "Teste2".into()),
                (1, "Teste1".into())
            ]
        );
    }
}
