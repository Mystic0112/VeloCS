use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

use super::{apply, domain::Profiles};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Falha ao acessar pro-config.json: {0}")]
    Io(#[from] io::Error),
    #[error("pro-config.json inválido: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Perfis inválidos ou versão incompatível em pro-config.json.")]
    Invalid,
    #[error("pro-config.json foi alterado fora do app. Gravação bloqueada.")]
    Changed,
}

pub struct Store {
    path: PathBuf,
    previous: Option<Vec<u8>>,
    data: Profiles,
    pending: bool,
    revision: u64,
    edits: BTreeMap<u64, BTreeMap<String, u64>>,
}

fn read(path: &Path) -> Result<Option<Vec<u8>>, Error> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

impl Store {
    pub fn open(dir: &Path) -> Result<Self, Error> {
        let path = dir.join("pro-config.json");
        let previous = read(&path)?;
        let data: Profiles = previous
            .as_deref()
            .map(serde_json::from_slice)
            .transpose()?
            .unwrap_or_default();
        if !data.valid() {
            return Err(Error::Invalid);
        }
        Ok(Self {
            path,
            previous,
            data,
            pending: false,
            revision: 0,
            edits: BTreeMap::new(),
        })
    }

    pub fn data(&self) -> &Profiles {
        &self.data
    }

    pub fn update(&mut self, change: impl FnOnce(&mut Profiles)) {
        let before = self.data.clone();
        change(&mut self.data);
        self.pending = true;
        self.revision += 1;
        for profile in &self.data.perfis {
            let Some(previous) = before.perfis.iter().find(|old| old.id == profile.id) else {
                continue;
            };
            if previous == profile {
                continue;
            }
            let previous = apply::fields(previous);
            let current = apply::fields(profile);
            for key in previous.keys().chain(current.keys()) {
                if previous.get(key) != current.get(key) {
                    self.edits
                        .entry(profile.id)
                        .or_default()
                        .insert(key.clone(), self.revision);
                }
            }
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn edits_since(&self, since: u64) -> BTreeMap<u64, BTreeSet<String>> {
        self.edits
            .iter()
            .filter_map(|(id, fields)| {
                let keys: BTreeSet<_> = fields
                    .iter()
                    .filter(|(_, revision)| **revision > since)
                    .map(|(key, _)| key.clone())
                    .collect();
                (!keys.is_empty()).then_some((*id, keys))
            })
            .collect()
    }

    pub fn capture(&mut self, capture: &csclient_steam::session::Capture) -> Result<bool, Error> {
        let mut next = self.data.clone();
        for profile in &mut next.perfis {
            apply::capture(profile, capture);
        }
        if next == self.data {
            return Ok(false);
        }
        let previous = std::mem::replace(&mut self.data, next);
        let was_pending = std::mem::replace(&mut self.pending, true);
        if let Err(error) = self.flush() {
            self.data = previous;
            self.pending = was_pending;
            return Err(error);
        }
        Ok(true)
    }

    pub fn flush(&mut self) -> Result<(), Error> {
        if !self.pending {
            return Ok(());
        }
        if !self.data.valid() {
            return Err(Error::Invalid);
        }
        let bytes = serde_json::to_vec_pretty(&self.data)?;
        let mut tmp = NamedTempFile::new_in(self.path.parent().ok_or(Error::Invalid)?)?;
        tmp.write_all(&bytes)?;
        tmp.as_file().sync_all()?;
        if read(&self.path)? != self.previous {
            return Err(Error::Changed);
        }
        tmp.persist(&self.path).map_err(|e| e.error)?;
        self.previous = Some(bytes);
        self.pending = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_changes_survive_switch_and_close() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        store.update(|p| p.rename("Azul"));
        store.flush().unwrap();
        store.update(|p| p.current().unwrap().change(7, 200.));
        store.update(Profiles::create);
        store.flush().unwrap();
        store.update(|p| p.current().unwrap().change(18, 65.));
        store.flush().unwrap();
        let saved = Store::open(dir.path()).unwrap();
        assert_eq!(saved.data, store.data);
        assert_eq!(saved.data.perfis[0].aim().cl_crosshaircolor_b, Some(200));
        assert_eq!(saved.data.perfis[0].nome, "Azul");
        assert!(saved.data.perfis[1].ativo);
    }

    #[test]
    fn opens_old_profile_without_quad_or_sniper_width() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("pro-config.json"),
            r#"{
                "version": 1,
                "perfis": [{
                    "id": 1, "nome": "Verde", "cor": [0, 255, 0], "ativo": true,
                    "mira": {"origem": "Importado", "valores": {"cl_crosshairstyle": 9}}
                }]
            }"#,
        )
        .unwrap();
        let mut saved = Store::open(dir.path()).unwrap();
        let aim = saved.data().perfis[0].aim();
        assert_eq!(aim.cl_crosshairstyle, Some(9));
        assert_eq!(aim.cl_crosshair_dynamic_maxdist_splitratio, None);
        assert_eq!(aim.cl_crosshair_sniper_width, None);

        saved.update(|profiles| {
            let p = profiles.current().unwrap();
            p.change(23, 0.62);
            p.change(24, 3.);
        });
        saved.flush().unwrap();
        let reopened = Store::open(dir.path()).unwrap();
        let aim = reopened.data().perfis[0].aim();
        assert_eq!(aim.cl_crosshair_dynamic_maxdist_splitratio, Some(0.62));
        assert_eq!(aim.cl_crosshair_sniper_width, Some(3.));
    }

    #[test]
    fn opens_previous_video_general_and_binds_shape() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("pro-config.json"),
            r#"{
                "version": 1,
                "perfis": [{
                    "id": 1, "nome": "Verde", "cor": [0, 255, 0], "ativo": true,
                    "video": {"origem": "Importado", "valores": {"defaultres": 1920}},
                    "geral": {"origem": "Importado", "valores": {"sensitivity": 1.5}},
                    "atalhos": {"origem": "Importado", "valores": {"SPACE": "+jump"}}
                }]
            }"#,
        )
        .unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        store.update(|profiles| {
            let p = profiles.current().unwrap();
            let settings = csclient_steam::settings::Settings::from(&*p);
            assert_eq!(settings.video.defaultres, Some(1920));
            assert_eq!(settings.mouse.sensitivity, Some(1.5));
            assert_eq!(settings.mouse.volume, None);
            super::super::binds::change(p, "+jump", Some("f"));
        });
        store.flush().unwrap();
        let reopened = Store::open(dir.path()).unwrap();
        assert_eq!(reopened.data().perfis[0].teclas_livres, ["space"]);
        assert!(
            fs::read_to_string(&store.path)
                .unwrap()
                .contains("unboundKeys")
        );
    }

    #[test]
    fn never_replaces_corrupt_data() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        store.update(Profiles::create);
        for bad in [
            "{",
            r#"{"version":1,"perfis":[]}"#,
            r#"{"version":2,"perfis":[]}"#,
        ] {
            fs::write(&store.path, bad).unwrap();
            assert!(Store::open(dir.path()).is_err());
            assert!(matches!(store.flush(), Err(Error::Changed)));
            assert_eq!(fs::read_to_string(&store.path).unwrap(), bad);
        }
    }
}
