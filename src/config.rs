use std::borrow::Cow;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};

use anyhow::{Context, anyhow, bail};
use log::warn;
use maplit::hashmap;
use merge::option::{overwrite_none, recurse, with_recurse_strategy};
use merge::vec::append;
use regex::RegexSet;
use serde::{Deserialize, Serialize};
use stow_cm_macros::Finalize;

use crate::base64;
use crate::constants::{
    CONFIG_FILE_NAME, DEFAULT_CRYPT_ALG, DEFAULT_DECRYPT_LEFT_BOUNDARY,
    DEFAULT_DECRYPT_RIGHT_BOUNDARY, PACK_ID_ENV, PACK_NAME_ENV,
};
use crate::error::Result;
use crate::merge::{Finalize, Merge, SystemInstance};
use crate::paths::{
    default_pack_decrypt, default_pack_target, global_config_path, global_xdg_config_path,
};
use crate::symlink::SymlinkMode;
use crate::util;

/// pack config
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Merge, Finalize)]
#[merge(strategy = overwrite_none)]
pub struct Config {
    /// 自定义包名，取代目录名作为 `PACK_NAME` 的值
    #[finalize(skip)]
    pub name: Option<String>,

    /// symlink mode
    #[serde(rename = "mode")]
    #[finalize(skip)]
    pub symlink_mode: Option<SymlinkMode>,

    /// install to target dir
    pub target: Option<PathBuf>,

    /// ignore file regx
    #[merge(strategy = with_recurse_strategy(append))]
    pub ignore: Option<Vec<String>>,

    /// override file regx
    #[serde(rename = "override")]
    #[merge(strategy = with_recurse_strategy(append))]
    pub over: Option<Vec<String>>,

    /// force override
    #[finalize(skip)]
    pub fold: Option<bool>,

    /// `pre_init` hook (option), executed before install creates links
    #[finalize(skip)]
    pub pre_init: Option<Command>,

    /// `post_init` hook (option), executed after install created links
    #[finalize(skip)]
    pub post_init: Option<Command>,

    /// `pre_clear` hook (option), executed before remove/clean deletes links
    #[finalize(skip)]
    pub pre_clear: Option<Command>,

    /// `post_clear` hook (option), executed after remove/clean deleted links
    #[finalize(skip)]
    pub post_clear: Option<Command>,

    /// **Deprecated**: old `init` hook, equivalent to [`Config::post_init`].
    ///
    /// Only kept so configs written before the hook split keep working; it is
    /// mapped to `post_init` when the config is loaded and will be removed in a
    /// future release. Use `post_init` instead.
    #[finalize(skip)]
    pub init: Option<Command>,

    /// **Deprecated**: old `clear` hook, equivalent to [`Config::post_clear`].
    ///
    /// Only kept so configs written before the hook split keep working; it is
    /// mapped to `post_clear` when the config is loaded and will be removed in a
    /// future release. Use `post_clear` instead.
    #[finalize(skip)]
    pub clear: Option<Command>,

    /// encrypted config
    pub encrypted: Option<EncryptedConfig>,
}

/// encrypted config
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Merge, Finalize)]
#[merge(strategy = overwrite_none)]
pub struct EncryptedConfig {
    /// enable default to false
    #[finalize(skip)]
    pub enable: Option<bool>,
    /// decrypted file path when install, default path is ${`XDG_STATE_HOME`:-~/.local/state}/stow-cm/${pack_name}/decrypted/
    pub decrypted_path: Option<PathBuf>,
    /// left boundary of content to be decrypted
    #[serde(alias = "left_boundry")]
    pub left_boundary: Option<String>,
    /// right boundary of content to be decrypted
    #[serde(alias = "right_boundry")]
    pub right_boundary: Option<String>,
    /// the algorithm of encrypted content, default to chacha20poly1305
    pub encrypted_alg: Option<String>,
    /// the algorithm of encrypted content, default to chacha20poly1305
    pub key_path: Option<PathBuf>,
}

/// 解析后的加密参数，由 [`EncryptedConfig::resolve`] 一次性生成
pub struct EncryptedParams<'a> {
    pub key: Vec<u8>,
    pub left_boundary: &'a str,
    pub right_boundary: &'a str,
    pub encrypted_alg: &'a str,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", content = "content")]
pub enum Command {
    /// executable bin / script
    Bin(PathBuf),

    /// shell script
    Shell(PathBuf),

    /// string script
    ShellStr(String),

    /// Makefile
    Make(PathBuf),

    /// python script
    Python(PathBuf),

    /// lua script
    Lua(PathBuf),
}

impl Config {
    /// parse config file
    pub fn from_path<P: AsRef<Path>>(config_path: P) -> Result<Option<Config>> {
        let config_path = util::shell_expand_full(config_path)?;
        if !config_path.exists() {
            return Ok(None);
        }
        let config_str = fs::read_to_string(config_path)?;
        let config: Config = toml::from_str(&config_str)?;
        Ok(Some(config))
    }

    /// get global config
    pub fn global() -> Result<Config> {
        let global_config = Config::from_path(global_config_path())?;
        let mut global_xdg_config = Config::from_path(global_xdg_config_path())?;
        recurse(&mut global_xdg_config, global_config);
        recurse(&mut global_xdg_config, Some(Config::default()));
        global_xdg_config.ok_or_else(|| anyhow!("failed to load global config"))
    }

    /// Normalize config by finalizing and merging system defaults.
    /// First maps deprecated hooks, then processes "!" markers, then merges system instance values.
    pub fn normalize(&mut self) {
        self.migrate_deprecated_hooks();
        self.finalize();
        self.merge(Config::system());
    }

    /// 把拆分钩子之前（0.31 之前）的 `init` / `clear` 映射到 `post_init` / `post_clear`。
    ///
    /// 旧字段在读取后即被清空，避免继续参与后续合并。新字段优先：
    /// 两者同时存在时只保留新字段并告警。
    fn migrate_deprecated_hooks(&mut self) {
        migrate_deprecated_hook(self.init.take(), &mut self.post_init, "init", "post_init");
        migrate_deprecated_hook(
            self.clear.take(),
            &mut self.post_clear,
            "clear",
            "post_clear",
        );
    }

    /// 校验配置中用户不可指定的取值。
    ///
    /// `mode = "move"` 仅供 `adopt` 内部构造使用（`planner::plan_adopt` 直接设置
    /// `MergeOption::symlink_mode`），若允许用户通过 `stow-cm.toml` / 全局配置启用，
    /// `install` 会写出 `mode = "move"` 的 track，而该 track 在 `remove`/`status`
    /// 下语义不完整（见报告 BUG-3）。因此在配置层直接拒绝，避免语义外泄。
    pub fn validate(&self) -> Result<()> {
        if self.symlink_mode == Some(SymlinkMode::Move) {
            bail!(
                "mode 'move' is reserved for internal adopt and cannot be configured; \
                 use 'symlink' or 'copy'"
            );
        }
        Ok(())
    }

    /// 解析 `pack_name`：优先取 `self.name`（stow-cm.toml 中自定义），回退到 pack 路径的最后一级目录名。
    pub fn resolve_pack_name<'a>(&'a self, pack: &'a Path) -> Result<Cow<'a, str>> {
        if let Some(ref name) = self.name {
            Ok(Cow::Borrowed(name.as_str()))
        } else {
            Ok(Cow::Owned(util::pack_name(pack)?))
        }
    }

    /// 加载 pack 配置并合并全局配置、normalize、shell 展开路径，返回就绪的运行时配置。
    /// `override_pack_name` 传入时优先使用（如交互式 init 中用户自定义了 pack name）。
    /// `allow_missing_config` 为 `true` 时，若 pack 目录下缺少 `stow-cm.toml` 则回退到全局配置；
    /// 为 `false` 时则报错 "not a pack"。
    pub fn for_pack(
        pack: &Path,
        global: &Config,
        override_pack_name: Option<&str>,
        allow_missing_config: bool,
    ) -> Result<Config> {
        let mut config = match Config::from_path(pack.join(CONFIG_FILE_NAME))? {
            Some(c) => {
                let mut merged = c;
                merged.merge(global.clone());
                merged
            }
            None => {
                if allow_missing_config {
                    global.clone()
                } else {
                    bail!(
                        "{}: not a pack (missing {})",
                        pack.display(),
                        CONFIG_FILE_NAME
                    );
                }
            }
        };
        config.normalize();
        config
            .validate()
            .map_err(|e| anyhow!("{}: {e}", pack.display()))?;

        let pack_name = match override_pack_name {
            Some(name) => Cow::Borrowed(name),
            None => config.resolve_pack_name(pack)?,
        };
        let context_map = hashmap! {
            PACK_ID_ENV => util::hash(&pack.to_string_lossy()),
            PACK_NAME_ENV => pack_name.to_string(),
        };
        config.target = expand_path(config.target, &context_map)?;
        config.encrypted = config
            .encrypted
            .map(|mut encrypted| {
                encrypted.key_path = expand_path(encrypted.key_path, &context_map)?;
                encrypted.decrypted_path = expand_path(encrypted.decrypted_path, &context_map)?;
                anyhow::Ok(encrypted)
            })
            .transpose()?;

        Ok(config)
    }

    /// 从 `self.ignore` 构造 `RegexSet`，消除 `command.rs` 和 `crypto_process` 中的重复构造逻辑。
    pub fn ignore_regex(&self) -> Result<Option<RegexSet>> {
        self.ignore
            .as_ref()
            .map(RegexSet::new)
            .transpose()
            .with_context(|| anyhow!("{:?}", self.ignore))
    }

    /// 从 `self.over` 构造 `RegexSet`，消除 `command.rs` 中的重复构造逻辑。
    pub fn over_regex(&self) -> Result<Option<RegexSet>> {
        self.over
            .as_ref()
            .map(RegexSet::new)
            .transpose()
            .with_context(|| anyhow!("{:?}", self.over))
    }
}

fn expand_path(path: Option<PathBuf>, context: &HashMap<&str, String>) -> Result<Option<PathBuf>> {
    path.map(|p| util::shell_expand_full_with_context(p, |key| context.get(key)))
        .transpose()
}

/// 将单个已废弃钩子映射到新字段；新字段已存在时保留新字段并告警。
fn migrate_deprecated_hook(
    legacy: Option<Command>,
    new: &mut Option<Command>,
    legacy_name: &str,
    new_name: &str,
) {
    let Some(hook) = legacy else {
        return;
    };
    if new.is_some() {
        warn!(
            "`{legacy_name}` is deprecated and ignored because `{new_name}` is also set; \
             remove `{legacy_name}` from your config"
        );
    } else {
        warn!(
            "`{legacy_name}` is deprecated and will be removed in a future release; \
             `{legacy_name}` was mapped to `{new_name}`, rename it in your config"
        );
        *new = Some(hook);
    }
}

impl Default for Config {
    fn default() -> Config {
        Config {
            name: None,
            symlink_mode: Some(SymlinkMode::Symlink),
            target: Some(default_pack_target().into()),
            ignore: None,
            over: None,
            fold: Some(true),
            pre_init: None,
            post_init: None,
            pre_clear: None,
            post_clear: None,
            init: None,
            clear: None,
            encrypted: Some(EncryptedConfig::default()),
        }
    }
}

impl Command {
    pub fn execute<I, K, V>(&self, wd: impl AsRef<Path>, envs: I) -> Result<()>
    where
        I: IntoIterator<Item = (K, V)> + Clone,
        K: AsRef<OsStr>,
        V: AsRef<OsStr>,
    {
        let mut command = match self {
            Self::Bin(path) => StdCommand::new(path.as_os_str()),

            Self::Make(path) => {
                let mut c = StdCommand::new("make");
                c.arg(path.as_os_str());
                c
            }

            Self::Shell(path) => {
                let mut c = StdCommand::new("sh");
                c.arg(path.as_os_str());
                c
            }

            Self::Python(path) => {
                let mut c = StdCommand::new("python");
                c.arg(path.as_os_str());
                c
            }

            Self::Lua(path) => {
                let mut c = StdCommand::new("lua");
                c.arg(path.as_os_str());
                c
            }

            Self::ShellStr(content) => {
                let mut c = StdCommand::new("sh");
                c.current_dir(&wd);
                c.envs(envs.clone());
                c.stdin(Stdio::piped());
                let mut child = c.spawn()?;
                child
                    .stdin
                    .take()
                    .ok_or_else(|| anyhow!("open sh error"))?
                    .write_all(content.as_bytes())?;
                // stdin 句柄在 write_all 完成后自动 drop，EOF 已发送
                let exit_status = child.wait()?;
                if !exit_status.success() {
                    bail!("hook script exited with {exit_status}");
                }
                return Ok(());
            }
        };
        let exit_status = command.current_dir(wd).envs(envs).status()?;
        if !exit_status.success() {
            bail!("hook script exited with {exit_status}");
        }
        Ok(())
    }
}

impl EncryptedConfig {
    /// 一次性解析所有加密参数（含密钥文件读取），消除 `command.rs` 中的重复提取逻辑
    pub fn resolve(&self, pack_name: &str) -> Result<EncryptedParams<'_>> {
        let key_path = self
            .key_path
            .as_ref()
            .ok_or_else(|| anyhow!("{pack_name}: key_path is not configured"))?;
        if !key_path.try_exists()? {
            bail!("{pack_name}: key_path not exist");
        }
        let key_base64 = fs::read_to_string(key_path).with_context(|| {
            format!(
                "{pack_name}: failed to read from key_path={}",
                key_path.display()
            )
        })?;
        let key = base64::decode(&key_base64)?;

        let left_boundary = self
            .left_boundary
            .as_ref()
            .ok_or_else(|| anyhow!("{pack_name}: left_boundary is not configured"))?
            .as_str();

        let right_boundary = self
            .right_boundary
            .as_ref()
            .ok_or_else(|| anyhow!("{pack_name}: right_boundary is not configured"))?
            .as_str();

        let encrypted_alg = self
            .encrypted_alg
            .as_ref()
            .ok_or_else(|| anyhow!("{pack_name}: encrypted_alg is not configured"))?
            .as_str();

        Ok(EncryptedParams {
            key,
            left_boundary,
            right_boundary,
            encrypted_alg,
        })
    }
}

impl Default for EncryptedConfig {
    fn default() -> Self {
        EncryptedConfig {
            enable: Some(false),
            decrypted_path: Some(default_pack_decrypt().into()),
            left_boundary: Some(DEFAULT_DECRYPT_LEFT_BOUNDARY.into()),
            right_boundary: Some(DEFAULT_DECRYPT_RIGHT_BOUNDARY.into()),
            encrypted_alg: Some(DEFAULT_CRYPT_ALG.into()),
            key_path: None,
        }
    }
}

impl SystemInstance for Config {
    fn system() -> Self {
        Config {
            name: None,
            symlink_mode: None,
            target: None,
            ignore: Some(vec![CONFIG_FILE_NAME.to_string()]),
            over: None,
            fold: None,
            pre_init: None,
            post_init: None,
            pre_clear: None,
            post_clear: None,
            init: None,
            clear: None,
            encrypted: None,
        }
    }
}

#[cfg(test)]
mod test {
    use merge::Merge;

    use super::{Config, EncryptedConfig};
    use crate::merge::Finalize;
    use crate::symlink::SymlinkMode;

    #[test]
    fn config_merge() {
        let mut left = Config {
            name: None,
            symlink_mode: Some(SymlinkMode::Symlink),
            target: Some("temp_a".into()),
            ignore: Some(vec!["a".to_owned()]),
            over: None,
            fold: Some(true),
            pre_init: None,
            post_init: None,
            pre_clear: None,
            post_clear: None,
            init: None,
            clear: None,
            encrypted: None,
        };
        let right = Config {
            name: None,
            symlink_mode: Some(SymlinkMode::Copy),
            target: Some("temp_b".into()),
            ignore: Some(vec!["b".to_owned()]),
            over: Some(vec!["a".to_owned()]),
            fold: Some(true),
            pre_init: None,
            post_init: None,
            pre_clear: None,
            post_clear: None,
            init: None,
            clear: None,
            encrypted: Some(EncryptedConfig::default()),
        };

        left.merge(right);
        assert_eq!(
            Config {
                name: None,
                symlink_mode: Some(SymlinkMode::Symlink),
                target: Some("temp_a".into()),
                ignore: Some(vec!["a".to_owned(), "b".to_owned()]),
                over: Some(vec!["a".to_owned()]),
                fold: Some(true),
                pre_init: None,
                post_init: None,
                pre_clear: None,
                post_clear: None,
                init: None,
                clear: None,
                encrypted: Some(EncryptedConfig::default()),
            },
            left
        );
    }

    fn make_config(target: Option<&str>, ignore: Option<Vec<&str>>) -> Config {
        Config {
            name: None,
            symlink_mode: None,
            target: target.map(Into::into),
            ignore: ignore.map(|v| v.into_iter().map(String::from).collect()),
            over: None,
            fold: None,
            pre_init: None,
            post_init: None,
            pre_clear: None,
            post_clear: None,
            init: None,
            clear: None,
            encrypted: None,
        }
    }

    #[test]
    fn finalize_unset_target() {
        let mut config = make_config(Some("!"), None);
        config.finalize();
        assert_eq!(config.target, None);
    }

    #[test]
    fn finalize_keeps_normal_target() {
        let mut config = make_config(Some("~/.config/test"), None);
        config.finalize();
        assert_eq!(config.target, Some("~/.config/test".into()));
    }

    #[test]
    fn finalize_unset_target_survives_merge() {
        // pack: target = "!" → 应穿透 merge，最终被 finalize 置 None
        let mut pack = Some(make_config(Some("!"), None));
        let global = Some(make_config(Some("~/.config/nvim"), None));
        merge::option::recurse(&mut pack, global);
        let mut config = pack.unwrap();
        config.finalize();
        assert_eq!(config.target, None);
    }

    #[test]
    fn finalize_array_truncate_override() {
        // pack: ['a', '!'] + global: ['x', 'y'] → 合并后 ['a', '!', 'x', 'y'] → 截断 → ['a']
        let mut pack = Some(make_config(None, Some(vec!["a", "!"])));
        let global = Some(make_config(None, Some(vec!["x", "y"])));
        merge::option::recurse(&mut pack, global);
        let mut config = pack.unwrap();
        config.finalize();
        assert_eq!(config.ignore, Some(vec!["a".to_owned()]));
    }

    #[test]
    fn finalize_array_truncate_clear_all() {
        // pack: ['!'] + global: ['x'] → 合并后 ['!', 'x'] → 截断 → [] → None
        let mut pack = Some(make_config(None, Some(vec!["!"])));
        let global = Some(make_config(None, Some(vec!["x"])));
        merge::option::recurse(&mut pack, global);
        let mut config = pack.unwrap();
        config.finalize();
        assert_eq!(config.ignore, None);
    }

    #[test]
    fn finalize_array_no_marker_merges_normally() {
        let mut pack = Some(make_config(None, Some(vec!["a"])));
        let global = Some(make_config(None, Some(vec!["b"])));
        merge::option::recurse(&mut pack, global);
        let config = pack.unwrap();
        assert_eq!(config.ignore, Some(vec!["a".to_owned(), "b".to_owned()]));
    }

    #[test]
    fn validate_rejects_move_mode() {
        // BUG-3：move 仅供 adopt 内部使用，用户配置必须被拒绝
        let config = Config {
            symlink_mode: Some(SymlinkMode::Move),
            ..Config::default()
        };
        let err = config.validate().expect_err("move mode must be rejected");
        assert!(
            err.to_string().contains("move"),
            "error should mention move: {err}"
        );
    }

    #[test]
    fn validate_accepts_public_modes() {
        for mode in [SymlinkMode::Symlink, SymlinkMode::Copy] {
            let config = Config {
                symlink_mode: Some(mode),
                ..Config::default()
            };
            assert!(config.validate().is_ok());
        }
    }

    #[test]
    fn legacy_hooks_are_mapped_on_load() {
        let mut config: Config = toml::from_str(
            r"
[init]
type = 'ShellStr'
content = 'setup.sh'

[clear]
type = 'ShellStr'
content = 'cleanup.sh'
",
        )
        .expect("legacy config must still parse");
        config.normalize();
        assert_eq!(
            config.post_init,
            Some(super::Command::ShellStr("setup.sh".into()))
        );
        assert_eq!(
            config.post_clear,
            Some(super::Command::ShellStr("cleanup.sh".into()))
        );
        assert_eq!(config.init, None);
        assert_eq!(config.clear, None);
    }

    #[test]
    fn new_hook_wins_over_legacy_hook() {
        let mut config: Config = toml::from_str(
            r"
[init]
type = 'ShellStr'
content = 'old.sh'

[post_init]
type = 'ShellStr'
content = 'new.sh'
",
        )
        .expect("config with both hooks must parse");
        config.normalize();
        assert_eq!(
            config.post_init,
            Some(super::Command::ShellStr("new.sh".into()))
        );
        assert_eq!(config.init, None);
    }
}
