# Config manager (gnu-stow like)

## USAGE

```
config manager (gnu-stow like)

Usage: stow-cm <COMMAND>

Commands:
  install  Install packs
  remove   Remove packs
  reload   Reload packs (remove and install)
  clean    Scan and clean all symlinks that link from pack to pack target
  encrypt  Scan files in the given pack for replacement variables, encrypt them, and replace them back to the original files
  decrypt  Scan files in the given pack for replacement variables, decrypt them, and replace them back to the original files
  list     List all installed packs and their status
  adopt    Adopt existing config directories into stow management (reverse takeover)
  status   Check consistency between installed links and the filesystem
  help     Print this message or the help of the given subcommand(s)

Options:
  -v, --verbose...  Increase log verbosity (-v debug, -vv trace)
  -q, --quiet       Quiet mode, only output errors
  -n, --dry-run     Preview changes without applying them
  -h, --help        Print help
  -V, --version     Print version
```

```sh
stow-cm install ./nvim /path/to/pack
stow-cm remove ./nvim /path/to/pack
stow-cm remove --id a1b2c3d4                              # remove by PACK_ID (supports prefix)
stow-cm reload ./nvim /path/to/pack
stow-cm reload --id a1b2c3d4                              # reload by PACK_ID
stow-cm clean ./nvim /path/to/pack                        # only works for symlink-mode packs
stow-cm clean --id a1b2c3d4                               # clean by PACK_ID
stow-cm status ./nvim                                     # check pack consistency
stow-cm status                                            # check all installed packs
stow-cm status --fix                                      # auto-fix missing links
stow-cm status --json                                     # machine-readable output
stow-cm list                                              # list all installed packs
stow-cm list --json                                       # list as JSON
stow-cm adopt ~/.config/fish -t ~/my-dotfiles             # adopt single config dir
stow-cm adopt ~/.config/fish ~/.config/nvim -t ~/stow     # adopt multiple dirs
stow-cm encrypt ./nvim /path/to/pack
stow-cm decrypt ./nvim /path/to/pack

# dry-run: preview what would happen without making changes
stow-cm install --dry-run ./nvim                          # preview install plan
stow-cm reload -n ./nvim                                  # preview reload operations
stow-cm remove -n --id a1b2c3d4                           # preview removal
stow-cm clean -n ./nvim                                   # preview cleanup
stow-cm adopt -n ~/.config/fish -t ~/my-dotfiles          # preview adoption

stow-cm install ./*
```

### Status Codes

`stow-cm status` reports one of the following per link:

| Status       | Meaning                                                      |
|-------------|--------------------------------------------------------------|
| `OK`        | Link on disk matches the track file record                   |
| `MISSING`   | Recorded link does not exist on the filesystem               |
| `DANGLING`  | Link exists but the source file it points to is gone         |
| `OVERWRITTEN` | Target path is occupied by a non-link file (manually replaced) |
| `DRIFT`     | Symlink points to a different target than what was recorded  |

Use `stow-cm status --fix` to automatically repair `MISSING` links by recreating them.
`OVERWRITTEN` and `DRIFT` are never auto-fixed — they require manual review.

### Dry Run

`-n` / `--dry-run` is a global flag that previews what would happen without actually modifying the filesystem. It works with all mutation commands (`install`, `remove`, `reload`, `clean`, `adopt`):

- **install**: shows the link plan and pre_init / post_init hooks, but creates no symlinks, writes no track file, and skips hook execution
- **remove**: shows which links would be removed and which pre_clear / post_clear hooks would run
- **reload**: shows both the remove and install plans
- **clean**: shows orphaned symlinks that would be cleaned up
- **adopt**: shows which files would be moved and which links would be created

Dry-run is always safe — it performs no filesystem writes.

## INSTALL

### Arch

```sh
paru -S stow-cm-bin
paru -S stow-cm-nightly-bin
# or with yay
yay -S stow-cm-bin
yay -S stow-cm-nightly-bin
```

## CONFIG

### Location

- `$XDG_CONFIG_HOME/stow-cm/config.toml`: common config
- `{stow pack dir}/stow-cm.toml`: pack config (required — directory without this file is not considered a valid pack)

> note: subdirectories under pack are not searched for stow-cm.toml

### Format

```toml
# toml format

# The following environment variables will be injected
# PACK_ID: hash of the package path.
# PACK_NAME: represents the last level of the package path.

# Custom pack name (default: the last level of the pack directory).
# It replaces ${PACK_NAME} in target / encrypted paths and the hook script env.
# Set it in the pack's stow-cm.toml only — a `name` in the common config is inherited by every pack.
# name = 'my-pack'

# when target is none both in pack_config and common_config, it will skip link the dir_tree
# env var support the default value: ${env:-default}
# target = '~'

# '!' unset the value (override global/default to None)
# works for all string/path fields: target, encrypted.decrypted_path, encrypted.key_path, etc.
# target = '!'

# default
target = '${XDG_CONFIG_HOME:-~/.config}/${PACK_NAME}/'

# override
override = [
    # single quotes not escaping
    '.*\.lua',
]

# ignore
ignore = [
    '.*\.md',
    ".*\\.lock",
]

# '!' in array: truncate at '!', only keep elements before it
# default merge strategy for arrays is append (pack + global)
# place '!' at the end to override (discard global values)
# ignore = ['.*\.md', '!']  # override: only '.*\.md', discard global ignore
# ignore = ['!']            # clear all ignore patterns

# default, create a tree-folding symlink
# NOTE: when [encrypted] is enabled, only directories whose files contain no
#       placeholder are folded; directories containing placeholders are expanded
#       and decrypted file-by-file.
fold = true

# default, use symlink, another mode is 'copy'
# NOTE: copy mode is incompatible with the `clean` command (clean only scans symlinks).
#       Use `remove` to uninstall copy-mode packs.
mode = 'symlink'

# lifecycle hooks, a non-zero exit aborts the command.
# install/adopt: pre_init -> link -> post_init
# remove/clean:  pre_clear -> unlink -> post_clear
# reload:        pre_clear -> reload -> post_init (links change in one plan, no hook in between)
[pre_init]
type = '[Bin/Python/Make/Lua/Shell/ShellStr]'
# Bin/Shell/Python/Make/Lua: file path relate on the pack
# ShellStr: string
content = 'pack_sub_path/to'

[post_init]
type = '[Bin/Python/Make/Lua/Shell/ShellStr]'
# Bin/Shell/Python/Make/Lua: file path relate on the pack
# ShellStr: string
content = '''
echo ${PACK_ID}
echo ${PACK_NAME}
if [ -d /path/to ]; then
  rm -rf /path/to
fi
'''

[pre_clear]
type = 'Shell'
content = 'pre-clear.sh'

[post_clear]
type = 'ShellStr'
content = 'rm -rf ~/.cache/my-pack'

[encrypted]
# Enable inline encryption/decryption (default: false)
enable = true

# ── The following have sensible defaults — uncomment only if needed ──

# Directory for decrypted files during install (supports ${PACK_ID} / ${PACK_NAME})
# decrypted_path = '${XDG_STATE_HOME:-~/.local/state}/stow-cm/${PACK_ID}/decrypted/'
# Left delimiter marking encrypted content — matches &{...} blocks in files
# left_boundary = '&{'
# Right delimiter marking encrypted content — matches &{...} blocks in files
# right_boundary = '}'
# Encryption algorithm: ChaCha20-Poly1305 | AES-128-GCM | AES-256-GCM
# encrypted_alg = 'ChaCha20-Poly1305'

# Path to the key file (required — file must contain base64-encoded key bytes)
key_path = '/path/to/key'

# During install only files whose content contains both the left and the right
# boundary (a complete placeholder) are decrypted; files without placeholders
# (and binary files) are linked/copied as-is, so edits to the pack take effect
# immediately.
```

### Migrating from `init` / `clear`

The hook split renamed them: `[init]` → `[post_init]`, `[clear]` → `[post_clear]`
(execution timing is unchanged — after install / after removal). The old names are still
read and mapped automatically, but they are **deprecated**: a warning is logged on load,
and they will be removed in a future release. When both the old and the new name are
present, the new one wins and the old one is ignored.

## TODO

- [x] ignore
- [x] override
- [x] pre/post init/clear hooks
- [x] valid conflict before install
- [x] protect mode (don't execute in non stow dir)
- [x] if target is none just skip stow dir
- [x] remove refact
- [x] github action (auto archive)

- [x] encrypted support
- [x] encrypted support skip binary file
- [ ] attr macro Merge

- [ ] more test and testable

- [x] doc update
- [x] refactor: clear cli command
- [x] pack unset global or default target value

- [x] log level from cli args

- [x] status command

- [ ] split override, bak file

- [x] unpack pack from args

- [x] move .stow-cm-track to $XDG_STATE_HOME

- [ ] pack related properties combine into struct

- [x] support file copy mode

- [x] encrypted decrypted ignore binary file

- [x] sh auto complete
