#!/usr/bin/env bash
# Installs, upgrades, rolls back or removes Rexcode for the current user.
set -euo pipefail
shopt -s nullglob dotglob

die() {
  echo "rexcode install: $*" >&2
  exit 1
}

usage() {
  cat <<'EOF'
usage: install.sh [--prefix DIR] [--provider mock|claude]
       install.sh --rollback [--restore-state] [--prefix DIR]
       install.sh --state-from BACKUP_ID [--prefix DIR]
       install.sh --uninstall [--prefix DIR]
EOF
}

source_dir=$(cd "$(dirname "$0")" && pwd)
mode=install
provider=
prefix=
restore_state=0
while (($#)); do
  case $1 in
    --prefix) prefix=${2:?--prefix needs a directory} && shift ;;
    --provider) provider=${2:?--provider needs a value} && shift ;;
    --rollback) mode=rollback ;;
    --state-from) mode=state; selected=${2:?--state-from needs the backup number}; shift ;;
    --uninstall) mode=uninstall ;;
    --restore-state) restore_state=1 ;;
    -h | --help) usage && exit 0 ;;
    *) usage >&2 && exit 2 ;;
  esac
  shift
done

[[ ${HOME:-} == /* ]] || die "HOME must be an absolute path"
if [[ -z $prefix ]]; then
  # The installed copy of this script manages the prefix it lives in.
  if [[ $source_dir == */lib/rexcode-install ]]; then
    prefix=${source_dir%/lib/rexcode-install}
  else
    prefix=$HOME/.local
  fi
fi
case $provider in
  '' | mock | claude) ;;
  *) die "provider must be mock or claude" ;;
esac
((!restore_state)) || [[ $mode == rollback ]] || die "--restore-state needs --rollback"

xdg() { if [[ ${1:-} == /* ]]; then echo "$1"; else echo "$2"; fi; }
data_home=$(xdg "${XDG_DATA_HOME:-}" "$HOME/.local/share")
config_home=$(xdg "${XDG_CONFIG_HOME:-}" "$HOME/.config")
state_dir=$(xdg "${XDG_STATE_HOME:-}" "$HOME/.local/state")/rexcode

# These paths are written into a unit, a desktop entry and a shell script.
unsafe='["\$`%&|:'$'\n'']'
for path in "$prefix" "$data_home" "$config_home"; do
  [[ $path == /* && ! $path =~ $unsafe ]] || die "unsupported path: $path"
done

bin_dir=$prefix/bin
lib_dir=$prefix/lib/rexcode
doc_dir=$prefix/share/doc/rexcode
meta=$prefix/lib/rexcode-install
manifest=$meta/manifest
unit=$config_home/systemd/user/rexcoded.service
desktop=$data_home/applications/rexcode.desktop

if [[ $mode == install ]]; then
  [[ -f $source_dir/VERSION && -f $source_dir/bin/rexcoded ]] ||
    die "run install.sh from an unpacked package"
else
  [[ -d $meta ]] || die "nothing is installed under $prefix"
fi

(umask 077 && mkdir -p "$meta/backups")
exec 8>"$meta/lock"
flock -n 8 || die "another install is running"

# rexcoded holds this lock while it runs. Holding it keeps the daemon stopped.
if [[ -f $state_dir/daemon.lock ]]; then
  exec 9<>"$state_dir/daemon.lock"
  flock -n 9 || die "rexcoded is running; stop it first (systemctl --user stop rexcoded)"
fi

# Every destination this package writes, one per line.
destinations() {
  local file
  for file in "$source_dir"/bin/*; do
    echo "$bin_dir/${file##*/}"
  done
  if [[ -f $source_dir/bin/rexcode ]]; then
    printf '%s\n' "$lib_dir/rexcode" "$lib_dir/libimpeller.so" "$desktop"
  fi
  echo "$unit"
  (cd "$source_dir/share/doc" && find . -type f) | while IFS= read -r file; do
    echo "$doc_dir/${file#./}"
  done
}

# Saves the installed manifest, every existing file we may replace and the state.
make_backup() {
  local last=0 entry number path
  for entry in "$meta"/backups/*; do
    number=${entry##*/}
    number=${number##*-}
    ((10#$number <= last)) || last=$((10#$number))
  done
  backup=$meta/backups/$(printf '%06d' $((last + 1)))
  local partial=$meta/partial
  rm -rf "$partial"
  (umask 077 && mkdir -p "$partial/files")
  : >"$partial/manifest"
  : >"$partial/saved"
  for path in "$meta/install.sh" "$meta/uninstall.sh"; do
    if [[ -f $path ]]; then cp -a "$path" "$partial/"; fi
  done
  [[ ! -f $manifest ]] || cp "$manifest" "$partial/manifest"
  while IFS= read -r path; do
    [[ -e $path || -L $path ]] || continue
    [[ ! -d $path || -L $path ]] || die "$path is a directory"
    [[ -d "$partial/files${path%/*}" ]] || mkdir -p "$partial/files${path%/*}"
    cp -a "$path" "$partial/files$path"
    echo "$path" >>"$partial/saved"
  done < <(sort -u "$partial/manifest" "$@")
  if [[ -d $state_dir ]]; then
    cp -a "$state_dir" "$partial/state"
  fi
  mv "$partial" "$backup"
}

remove_installed() {
  local path
  [[ -f $manifest ]] || return 0
  # Keep argument lists bounded even for hundreds of license files.
  local -a batch
  while mapfile -t -n 64 batch && ((${#batch[@]})); do
    rm -f -- "${batch[@]}"
  done <"$manifest"
  for path in "$lib_dir" "$doc_dir"; do
    [[ ! -d $path ]] || find "$path" -depth -type d -empty -delete
  done
  rm -f "$manifest"
}

restore_files() {
  local from=$1 path
  remove_installed
  for path in "$from/install.sh" "$from/uninstall.sh"; do
    if [[ -f $path ]]; then place "$path" "$meta/${path##*/}" 755; fi
  done
  while IFS= read -r path; do
    [[ -d "${path%/*}" ]] || mkdir -p "${path%/*}"
    cp -aT --remove-destination -- "$from/files$path" "$path"
  done <"$from/saved"
  [[ ! -s $from/manifest ]] || cp "$from/manifest" "$manifest"
}

# Moves the current state aside; nothing is deleted.
replace_state() {
  local from=$1/state entry kept
  [[ -d $from ]] || die "this backup holds no state"
  (umask 077 && mkdir -p "$state_dir")
  kept=$(mktemp -d "$state_dir.replaced-XXXXXX")
  for entry in "$state_dir"/*; do
    [[ ${entry##*/} == daemon.lock ]] || mv "$entry" "$kept/"
  done
  for entry in "$from"/*; do
    [[ ${entry##*/} == daemon.lock ]] || cp -a "$entry" "$state_dir/"
  done
  echo "Previous state kept in $kept"
}

place() {
  local from=$1 to=$2 permissions=$3
  install -DT -m "$permissions" -- "$from" "$to"
}

# Writes a template with @BINDIR@ and @PROVIDER@ filled in.
render() {
  local content
  content=$(<"$1")
  content=${content//@BINDIR@/$bin_dir}
  content=${content//@PROVIDER@/$provider}
  mkdir -p "${2%/*}"
  rm -f "$2"
  printf '%s\n' "$content" >"$2"
  chmod 644 "$2"
}

pending=
recover() {
  local status=$?
  if [[ -n $pending ]]; then
    echo "rexcode install: failed; restoring the previous files" >&2
    restore_files "$pending"
    mv "$pending" "$meta/backups/used-${pending##*/}"
  fi
  exit "$status"
}
trap recover EXIT
trap 'exit 130' INT TERM

case $mode in
  install)
    if [[ -z $provider ]]; then
      # An upgrade keeps the provider the service already used.
      provider=mock
      if [[ -f $unit ]] && grep -q -- '--provider claude$' "$unit"; then
        provider=claude
      fi
    fi
    destinations >"$meta/next"
    make_backup "$meta/next"
    pending=$backup
    remove_installed
    # Written first, so that recovery also removes a partly copied package.
    cp "$meta/next" "$manifest"
    for file in "$source_dir"/bin/*; do
      [[ ${file##*/} == rexcode ]] || place "$file" "$bin_dir/${file##*/}" 755
    done
    if [[ -f $source_dir/bin/rexcode ]]; then
      place "$source_dir/bin/rexcode" "$lib_dir/rexcode" 755
      place "$source_dir/lib/libimpeller.so" "$lib_dir/libimpeller.so" 755
      rm -f "$bin_dir/rexcode"
      cat >"$bin_dir/rexcode" <<EOF
#!/bin/sh
LD_LIBRARY_PATH="$lib_dir\${LD_LIBRARY_PATH:+:\$LD_LIBRARY_PATH}" exec "$lib_dir/rexcode" "\$@"
EOF
      chmod 755 "$bin_dir/rexcode"
      render "$source_dir/share/rexcode.desktop" "$desktop"
    fi
    render "$source_dir/share/rexcoded.service" "$unit"
    (cd "$source_dir/share/doc" && find . -type f) | while IFS= read -r file; do
      place "$source_dir/share/doc/${file#./}" "$doc_dir/${file#./}" 644
    done
    place "$source_dir/install.sh" "$meta/install.sh" 755
    place "$source_dir/uninstall.sh" "$meta/uninstall.sh" 755
    pending=
    rm -f "$meta/next"
    echo "Installed Rexcode $(<"$source_dir/VERSION") under $prefix"
    echo "Start the daemon: systemctl --user daemon-reload && systemctl --user enable --now rexcoded"
    echo "Roll back or remove with the scripts in $meta"
    ;;
  uninstall)
    [[ -f $manifest ]] || die "nothing is installed under $prefix"
    make_backup
    pending=$backup
    remove_installed
    pending=
    echo "Removed Rexcode. Messages in $state_dir and backups in $meta were kept."
    echo "Run: systemctl --user disable rexcoded; systemctl --user daemon-reload"
    ;;
  state)
    [[ $selected =~ ^[0-9]{6,}$ ]] || die "expected a numeric backup ID"
    replace_state "$meta/backups/used-$selected"
    ;;
  rollback)
    backups=("$meta"/backups/[0-9]*)
    ((${#backups[@]})) || die "there is no backup to roll back to"
    previous=${backups[-1]}
    ((!restore_state)) || [[ -d $previous/state ]] || die "this backup holds no state"
    restore_files "$previous"
    ((!restore_state)) || replace_state "$previous"
    # Kept for manual recovery, but not offered to the next rollback.
    mv "$previous" "$meta/backups/used-${previous##*/}"
    echo "Rolled back using backup ${previous##*/}. Run systemctl --user daemon-reload"
    if ((!restore_state)) && [[ -d $meta/backups/used-${previous##*/}/state ]]; then
      echo "Restore matching data later with install.sh --state-from ${previous##*/}"
    fi
    ;;
esac
