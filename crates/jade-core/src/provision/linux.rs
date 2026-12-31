//! Linux steps, as POSIX sh. Tested against Debian, Ubuntu, Fedora, Alpine
//! (busybox) and Arch userlands.

use std::fmt::Write as _;
use std::path::Path;

use base64::Engine as _;

use super::{RESTART_PLACEHOLDER, Step};
use crate::error::{Error, Result};
use crate::interp::resolve_path;
use crate::spec::*;
use crate::transport::sh_quote as q;

/// Helpers shared by every step.
pub fn prelude(check: bool) -> String {
    format!(
        r#"set -u
JADE_CHECK={check}
export PATH="/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:$PATH"
export LC_ALL=C
changed() {{ printf '::jade::changed %s\n' "$*"; }}
live() {{ [ "$JADE_CHECK" = 0 ]; }}
have() {{ command -v "$1" >/dev/null 2>&1; }}
die() {{ printf 'jade: %s\n' "$*" >&2; exit 1; }}
detect_pm() {{
  for m in apt-get dnf yum apk pacman zypper; do
    if have "$m"; then echo "$m"; return 0; fi
  done
  die "no supported package manager found (apt, dnf, yum, apk, pacman, zypper)"
}}
pm_install() {{
  pm=$(detect_pm)
  case $pm in
    apt-get) DEBIAN_FRONTEND=noninteractive; export DEBIAN_FRONTEND; apt_get install -y -q -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold "$@" ;;
    dnf|yum) "$pm" install -y -q "$@" ;;
    apk) apk add -q "$@" ;;
    pacman) pacman -S --noconfirm --needed "$@" ;;
    zypper) zypper -n -q install "$@" ;;
  esac
}}
# a fresh cloud image updates itself at boot, so wait for that to finish
apt_get() {{ apt-get -o DPkg::Lock::Timeout=900 "$@"; }}
init_system() {{
  if have systemctl && [ -d /run/systemd/system ]; then echo systemd
  elif have rc-service; then echo openrc
  else echo sysv; fi
}}
"#,
        check = u8::from(check)
    )
}

fn b64(data: &[u8]) -> String {
    let enc = base64::engine::general_purpose::STANDARD.encode(data);
    // Wrap so no line is absurdly long (busybox base64 handles either).
    enc.as_bytes().chunks(76).map(|c| std::str::from_utf8(c).unwrap()).collect::<Vec<_>>().join("\n")
}

pub fn steps(os: &LinuxOs, base_dir: &Path) -> Result<Vec<Step>> {
    let mut steps = Vec::new();
    let mut push = |resource: String, body: String| {
        steps.push(Step { resource, body, restart_on: Vec::new(), keep_output: false });
    };

    if let Some(h) = &os.hostname {
        push("os/hostname".into(), hostname(h));
    }
    if let Some(p) = &os.packages {
        push("os/packages".into(), packages(p));
    }
    if let Some(tz) = &os.timezone {
        push("os/timezone".into(), timezone(tz));
    }
    for g in &os.groups {
        push(format!("os/groups/{g}"), group(g));
    }
    for (name, u) in &os.users {
        push(format!("os/users/{name}"), user(name, u));
    }
    for f in &os.files {
        push(format!("os/files[{}]", f.path), file(f, base_dir)?);
    }
    if let Some(s) = &os.ssh_server {
        push("os/ssh_server".into(), ssh_server(s));
    }
    for (name, s) in &os.services {
        steps.push(Step {
            resource: format!("os/services/{name}"),
            body: service(name, s),
            restart_on: s.restart_on.clone(),
            keep_output: false,
        });
    }
    for (i, e) in os.exec.iter().enumerate() {
        steps.push(Step {
            resource: format!("os/exec/{i}"),
            body: exec(&e.detailed()),
            restart_on: Vec::new(),
            keep_output: true,
        });
    }
    Ok(steps)
}

fn hostname(h: &str) -> String {
    let short = h.split('.').next().unwrap_or(h);
    let hosts_line = if short == h { h.to_string() } else { format!("{h} {short}") };
    format!(
        r#"want={h}
cur=$(cat /etc/hostname 2>/dev/null || hostname 2>/dev/null)
if [ "$cur" != "$want" ]; then
  changed "hostname $cur -> $want"
  if live; then
    if have hostnamectl && hostnamectl set-hostname "$want" 2>/dev/null; then :; else
      printf '%s\n' "$want" > /etc/hostname
      hostname "$want" 2>/dev/null || true
    fi
  fi
fi
line={hosts_line}
if ! grep -q "^127\.0\.1\.1[[:space:]]\{{1,\}}$line\$" /etc/hosts 2>/dev/null; then
  changed "/etc/hosts: 127.0.1.1 $line"
  if live; then
    tmp=$(mktemp)
    grep -v '^127\.0\.1\.1[[:space:]]' /etc/hosts > "$tmp" 2>/dev/null || true
    printf '127.0.1.1 %s\n' "$line" >> "$tmp"
    cat "$tmp" > /etc/hosts && rm -f "$tmp"
  fi
fi
"#,
        h = q(h),
        hosts_line = q(&hosts_line)
    )
}

fn timezone(tz: &str) -> String {
    format!(
        r#"want={tz}
if [ ! -e "/usr/share/zoneinfo/$want" ]; then
  # Minimal images (Alpine, containers) ship without zone data.
  if [ ! -e /usr/share/zoneinfo/UTC ] && [ ! -e /usr/share/zoneinfo/Etc/UTC ]; then
    changed "install tzdata"
    if ! live; then changed "timezone -> $want"; exit 0; fi
    {{ [ "$(detect_pm)" = apt-get ] && apt_get update -q >/dev/null 2>&1; pm_install tzdata >/dev/null; }} || die "installing tzdata failed"
  fi
  [ -e "/usr/share/zoneinfo/$want" ] || die "unknown time zone $want"
fi
cur=$(readlink /etc/localtime 2>/dev/null | sed 's|.*/zoneinfo/||')
# UTC and Etc/UTC (and other aliases) are the same zone.
if ! cmp -s /etc/localtime "/usr/share/zoneinfo/$want"; then
  changed "timezone ${{cur:-unset}} -> $want"
  if live; then
    if have timedatectl && timedatectl set-timezone "$want" 2>/dev/null; then :; else
      ln -sf "/usr/share/zoneinfo/$want" /etc/localtime
    fi
    [ -f /etc/timezone ] && printf '%s\n' "$want" > /etc/timezone
  fi
fi
"#,
        tz = q(tz)
    )
}

fn words(items: &[String]) -> String {
    items.iter().map(|s| q(s)).collect::<Vec<_>>().join(" ")
}

fn packages(p: &LinuxPackages) -> String {
    let pm = match p.manager {
        LinuxPackageManager::Auto => "$(detect_pm)".to_string(),
        LinuxPackageManager::Apt => "apt-get".into(),
        LinuxPackageManager::Dnf => "dnf".into(),
        LinuxPackageManager::Yum => "yum".into(),
        LinuxPackageManager::Apk => "apk".into(),
        LinuxPackageManager::Pacman => "pacman".into(),
        LinuxPackageManager::Zypper => "zypper".into(),
    };
    format!(
        r#"pm={pm}
have "$pm" || die "package manager $pm not found"
export DEBIAN_FRONTEND=noninteractive
installed() {{
  case $pm in
    apt-get) dpkg-query -W -f='${{Status}}' "$1" 2>/dev/null | grep -q 'install ok installed' ;;
    dnf|yum|zypper) rpm -q --whatprovides "$1" >/dev/null 2>&1 ;;
    apk) apk info -e "$1" >/dev/null 2>&1 ;;
    pacman) pacman -Qi "$1" >/dev/null 2>&1 || pacman -Qg "$1" >/dev/null 2>&1 ;;
  esac
}}
# pacman 7 drops root with Landlock before it downloads, and fails on kernels
# built without it (Proxmox containers).
pacman_refresh() {{
  if out=$(pacman -Sy --noconfirm 2>&1); then return 0; fi
  case $out in
    *Landlock*) ;;
    *) printf '%s\n' "$out" >&2; return 1 ;;
  esac
  opt=DisableSandboxFilesystem
  pacman -h -S 2>/dev/null | grep -q -- --disable-sandbox-filesystem || opt=DisableSandbox
  changed "turn on $opt in /etc/pacman.conf (this kernel has no Landlock)"
  sed -i "0,/^\[options\]/s//[options]\n$opt/" /etc/pacman.conf
  pacman -Sy --noconfirm >/dev/null
}}
refresh() {{
  # a VM on its first boot: let cloud-init and Arch's keyring setup finish
  if have cloud-init && have timeout; then timeout 900 cloud-init status --wait >/dev/null 2>&1 || true; fi
  if [ "$pm" = pacman ]; then
    for _ in $(seq 150); do [ "$(systemctl is-active pacman-init 2>/dev/null)" = activating ] || break; sleep 2; done
    # container images come without a keyring
    if have pacman-key && [ ! -s /etc/pacman.d/gnupg/pubring.gpg ] && [ ! -s /etc/pacman.d/gnupg/pubring.kbx ]; then
      changed "set up pacman's keyring"
      pacman-key --init >/dev/null 2>&1 && pacman-key --populate >/dev/null 2>&1 || die "setting up pacman's keyring failed"
    fi
  fi
  case $pm in
    apt-get) apt_get update -q >/dev/null ;;
    dnf|yum) "$pm" makecache -q >/dev/null ;;
    apk) apk update -q >/dev/null ;;
    pacman) pacman_refresh ;;
    zypper) zypper -n -q refresh >/dev/null ;;
  esac
}}
upgradable() {{
  case $pm in
    apt-get) apt-get -s -o Debug::NoLocking=1 dist-upgrade 2>/dev/null | grep -c '^Inst ' ;;
    dnf|yum) "$pm" -q check-update 2>/dev/null | grep -c '^[[:alnum:]]' ;;
    apk) apk -u list 2>/dev/null | grep -c . ;;
    pacman) pacman -Qu 2>/dev/null | grep -c . ;;
    zypper) zypper -n -q lu 2>/dev/null | grep -c '^v ' ;;
  esac
}}
missing=""
for p in {install}; do installed "$p" || missing="$missing $p"; done
extra=""
for p in {remove}; do installed "$p" && extra="$extra $p"; done
upgrade={upgrade}
update={update}
if live && [ "$update" = 1 ] && {{ [ -n "$missing" ] || [ "$upgrade" = 1 ]; }}; then refresh || die "refreshing package indexes failed"; fi
if [ -n "$missing" ]; then
  changed "install$missing"
  if live; then
    # shellcheck disable=SC2086
    case $pm in
      apt-get) apt_get install -y -q -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold $missing ;;
      dnf|yum) "$pm" install -y -q $missing ;;
      apk) apk add -q $missing ;;
      # Arch does not support partial upgrades: new packages next to old
      # libraries break, so a refreshed index means upgrading too
      pacman) if [ "$update" = 1 ]; then pacman -Su --noconfirm --needed $missing; else pacman -S --noconfirm --needed $missing; fi ;;
      zypper) zypper -n -q install $missing ;;
    esac || die "installing$missing failed"
  fi
fi
if [ -n "$extra" ]; then
  changed "remove$extra"
  if live; then
    case $pm in
      apt-get) apt_get remove -y -q $extra ;;
      dnf|yum) "$pm" remove -y -q $extra ;;
      apk) apk del -q $extra ;;
      pacman) pacman -R --noconfirm $extra ;;
      zypper) zypper -n -q remove $extra ;;
    esac || die "removing$extra failed"
  fi
fi
if [ "$upgrade" = 1 ]; then
  n=$(upgradable || true)
  if [ "${{n:-0}}" -gt 0 ] 2>/dev/null; then
    changed "upgrade $n packages"
    if live; then
      case $pm in
        apt-get) apt_get dist-upgrade -y -q -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold ;;
        dnf|yum) "$pm" upgrade -y -q ;;
        apk) apk upgrade -q ;;
        pacman) pacman -Su --noconfirm ;;
        zypper) zypper -n -q update ;;
      esac || die "upgrading packages failed"
    fi
  fi
fi
"#,
        install = if p.install.is_empty() { "''".into() } else { words(&p.install) },
        remove = if p.remove.is_empty() { "''".into() } else { words(&p.remove) },
        upgrade = u8::from(p.upgrade),
        update = u8::from(p.update),
    )
    // The `for p in ''` loops see one empty word; `installed ""` is false and
    // would add a blank entry, so filter it out.
    .replace("for p in ''; do installed \"$p\" || missing=\"$missing $p\"; done", ":")
    .replace("for p in ''; do installed \"$p\" && extra=\"$extra $p\"; done", ":")
}

fn group(g: &str) -> String {
    format!(
        r#"g={g}
if ! getent group "$g" >/dev/null 2>&1; then
  changed "create group $g"
  if live; then
    if have groupadd; then groupadd "$g"; else addgroup "$g"; fi || die "creating group $g failed"
  fi
fi
"#,
        g = q(g)
    )
}

/// Ensures the user (shell word, e.g. `"$u"`) is in the group (shell word).
fn ensure_member(u: &str, g: &str) -> String {
    format!(
        r#"if ! id -nG {u} 2>/dev/null | tr ' ' '\n' | grep -qx {g}; then
  changed "add "{u}" to group "{g}
  if live; then
    getent group {g} >/dev/null 2>&1 || die "group "{g}" does not exist"
    if have usermod; then usermod -aG {g} {u}; elif have adduser; then adduser {u} {g}; else gpasswd -a {u} {g}; fi || die "adding to group "{g}" failed"
  fi
fi
"#
    )
}

fn user(name: &str, u: &LinuxUser) -> String {
    let mut s = format!("u={}\n", q(name));
    if u.state == Presence::Absent {
        s.push_str(
            r#"if id "$u" >/dev/null 2>&1; then
  changed "remove user $u"
  if live; then
    if have userdel; then userdel -r "$u" 2>/dev/null || userdel "$u"; else deluser --remove-home "$u" 2>/dev/null || deluser "$u"; fi || die "removing user $u failed"
    rm -f "/etc/sudoers.d/jade-$u"
  fi
fi
"#,
        );
        return s;
    }

    let home = u.home.clone().unwrap_or_else(|| if name == "root" { "/root".into() } else { format!("/home/{name}") });
    let _ = write!(
        s,
        r#"shell={shell}
home={home}
system={system}
if [ -z "$shell" ]; then
  if [ "$system" = 1 ]; then shell=$(command -v nologin 2>/dev/null || echo /sbin/nologin)
  elif [ -x /bin/bash ]; then shell=/bin/bash
  else shell=/bin/sh; fi
fi
creating=0
if ! id "$u" >/dev/null 2>&1; then
  changed "create user $u"
  creating=1
  if live; then
    # A group named like the user (e.g. from `groups`) becomes its primary
    # group; otherwise useradd refuses to create the user-private group.
    if grep -q "^$u:" /etc/group 2>/dev/null; then own_group=1; else own_group=0; fi
    if have useradd; then
      set -- -s "$shell"
      [ "$own_group" = 1 ] && set -- "$@" -g "$u"
      if [ "$system" = 1 ]; then useradd --system "$@" "$u"; else useradd -m -d "$home" "$@" "$u"; fi
    else
      set -- -s "$shell"
      [ "$own_group" = 1 ] && set -- "$@" -G "$u"
      if [ "$system" = 1 ]; then adduser -S -D "$@" "$u"; else adduser -D -h "$home" "$@" "$u"; fi
    fi || die "creating user $u failed"
  fi
fi
"#,
        shell = q(u.shell.as_deref().unwrap_or("")),
        home = q(&home),
        system = u8::from(u.system),
    );
    if let Some(sh) = &u.shell {
        let _ = write!(
            s,
            r#"if [ "$creating" = 0 ]; then
  cur=$(getent passwd "$u" | cut -d: -f7)
  if [ "$cur" != {sh} ]; then
    changed "shell of $u: $cur -> "{sh}
    if live; then
      if have usermod; then usermod -s {sh} "$u"; elif have chsh; then chsh -s {sh} "$u"; else die "cannot change shell: install shadow (usermod)"; fi
    fi
  fi
fi
"#,
            sh = q(sh)
        );
    }
    s.push_str("if [ \"$JADE_CHECK\" = 1 ] && [ \"$creating\" = 1 ]; then\n");
    // In check mode a user that doesn't exist yet can't be inspected further.
    for g in &u.groups {
        let _ = writeln!(s, "  changed \"add $u to group \"{}", q(g));
    }
    if u.admin {
        s.push_str("  changed \"grant sudo to $u\"\n");
    }
    if u.password.is_some() || u.password_hash.is_some() {
        s.push_str("  changed \"set password of $u\"\n");
    }
    if !u.ssh_keys.is_empty() {
        let _ = writeln!(s, "  changed \"authorized_keys of $u ({} keys)\"", u.ssh_keys.len());
    }
    s.push_str("  exit 0\nfi\n");

    for g in &u.groups {
        s.push_str(&ensure_member("\"$u\"", &q(g)));
    }

    // sudo: a drop-in file works whatever the distro does with sudo/wheel.
    let sudoers = format!("/etc/sudoers.d/jade-{name}");
    if u.admin {
        let rule = if u.sudo_nopasswd { "ALL=(ALL:ALL) NOPASSWD: ALL" } else { "ALL=(ALL:ALL) ALL" };
        let _ = write!(
            s,
            r#"if ! have sudo; then
  changed "install sudo"
  if live; then pm_install sudo || die "installing sudo failed"; fi
fi
for adm in sudo wheel; do
  if getent group "$adm" >/dev/null 2>&1; then
{member}    break
  fi
done
want="$(printf '# Managed by Jade\n%s' "$u {rule}")"
f={sudoers}
if [ "$(cat "$f" 2>/dev/null)" != "$want" ]; then
  changed "sudo rule for $u"
  if live; then
    mkdir -p /etc/sudoers.d
    tmp=$(mktemp)
    printf '%s\n' "$want" > "$tmp"
    if have visudo && ! visudo -cqf "$tmp"; then rm -f "$tmp"; die "generated sudoers rule is invalid"; fi
    chmod 0440 "$tmp" && mv -f "$tmp" "$f"
  fi
fi
"#,
            member = ensure_member("\"$u\"", "\"$adm\"").lines().map(|l| format!("    {l}\n")).collect::<String>(),
            rule = rule,
            sudoers = q(&sudoers),
        );
    } else {
        let _ = writeln!(
            s,
            r#"if [ -e {f} ]; then changed "remove sudo rule for $u"; if live; then rm -f {f}; fi; fi"#,
            f = q(&sudoers)
        );
    }

    if let Some(hash) = &u.password_hash {
        let _ = write!(
            s,
            r#"want={hash}
cur=$(getent shadow "$u" 2>/dev/null | cut -d: -f2)
[ -n "$cur" ] || cur=$(grep "^$u:" /etc/shadow | cut -d: -f2)
if [ "$cur" != "$want" ]; then
  changed "set password of $u"
  if live; then printf '%s:%s\n' "$u" "$want" | chpasswd -e || die "setting password failed"; fi
fi
"#,
            hash = q(hash)
        );
    } else if let Some(pw) = &u.password {
        let _ = write!(
            s,
            r#"pw={pw}
cur=$(getent shadow "$u" 2>/dev/null | cut -d: -f2)
[ -n "$cur" ] || cur=$(grep "^$u:" /etc/shadow | cut -d: -f2)
same=0
case $cur in
  '$'*)
    if have perl; then
      calc=$(printf '%s\n' "$pw" | perl -e '$p=<STDIN>; chomp $p; print crypt($p, $ARGV[0]) // ""' "$cur" 2>/dev/null)
      [ "$calc" = "$cur" ] && same=1
    elif have cryptpw; then
      # busybox (Alpine): no perl, but cryptpw can re-hash with the same salt.
      id=$(printf '%s' "$cur" | cut -d'$' -f2); salt=$(printf '%s' "$cur" | cut -d'$' -f3)
      case $id in 1) m=md5 ;; 5) m=sha256 ;; 6) m=sha512 ;; *) m= ;; esac
      if [ -n "$m" ]; then
        calc=$(printf '%s\n' "$pw" | cryptpw -s -m "$m" -S "$salt" 2>/dev/null)
        [ "$calc" = "$cur" ] && same=1
      fi
    fi ;;
esac
if [ "$same" = 0 ]; then
  changed "set password of $u"
  if live; then printf '%s:%s\n' "$u" "$pw" | chpasswd || die "setting password failed"; fi
fi
"#,
            pw = q(pw)
        );
    }

    // authorized_keys: own only the marked block.
    let mut block = String::from("# BEGIN jade managed keys\n");
    for k in &u.ssh_keys {
        block.push_str(k.trim());
        block.push('\n');
    }
    block.push_str("# END jade managed keys");
    let _ = write!(
        s,
        r#"home=$(getent passwd "$u" | cut -d: -f6)
nkeys={nkeys}
f="$home/.ssh/authorized_keys"
cur=$(sed -n '/^# BEGIN jade managed keys$/,/^# END jade managed keys$/p' "$f" 2>/dev/null)
want={block}
if [ "$nkeys" = 0 ]; then want=""; fi
if [ "$cur" != "$want" ]; then
  changed "authorized_keys of $u ($nkeys managed keys)"
  if live; then
    grp=$(id -gn "$u")
    mkdir -p "$home/.ssh"
    tmp=$(mktemp)
    if [ -f "$f" ]; then sed '/^# BEGIN jade managed keys$/,/^# END jade managed keys$/d' "$f" > "$tmp"; fi
    [ -n "$want" ] && printf '%s\n' "$want" >> "$tmp"
    cat "$tmp" > "$f" && rm -f "$tmp"
    chmod 700 "$home/.ssh" && chmod 600 "$f"
    chown "$u:$grp" "$home/.ssh" "$f"
    if have restorecon; then restorecon -R "$home/.ssh" 2>/dev/null || true; fi
  fi
fi
"#,
        nkeys = u.ssh_keys.len(),
        block = q(&block)
    );
    s
}

fn file(f: &File, base_dir: &Path) -> Result<String> {
    let mut s = format!("path={}\n", q(&f.path));
    if f.state == Presence::Absent {
        let rm = if f.kind == FileType::Directory { "rm -rf" } else { "rm -f" };
        let _ = write!(
            s,
            r#"if [ -e "$path" ] || [ -L "$path" ]; then
  changed "remove $path"
  if live; then {rm} -- "$path" || die "removing $path failed"; fi
  printf '::jade::file-changed %s\n' "$path"
fi
"#
        );
        return Ok(s);
    }
    match f.kind {
        FileType::Directory => s.push_str(
            r#"if [ ! -d "$path" ]; then
  changed "create directory $path"
  if live; then mkdir -p -- "$path" || die "creating $path failed"; fi
  printf '::jade::file-changed %s\n' "$path"
fi
"#,
        ),
        FileType::File => {
            let data = match (&f.content, &f.source) {
                (Some(c), _) => Some(c.as_bytes().to_vec()),
                (None, Some(src)) => {
                    let p = resolve_path(base_dir, src);
                    Some(std::fs::read(&p).map_err(|e| Error::other(format!("cannot read {}: {e}", p.display())))?)
                }
                (None, None) => None,
            };
            match data {
                Some(bytes) => {
                    let _ = write!(
                        s,
                        r#"want=$(mktemp)
base64 -d > "$want" <<'JADE_EOF'
{data}
JADE_EOF
if ! cmp -s "$want" "$path"; then
  changed "write $path ({len} bytes)"
  if live; then
    mkdir -p -- "$(dirname -- "$path")"
    tmp="$path.jade.$$"
    cp "$want" "$tmp" || die "writing $path failed"
    # Keep the old file's mode and owner; new files get 0644.
    if [ -e "$path" ]; then
      chmod "$(stat -c %a "$path")" "$tmp"; chown "$(stat -c %u:%g "$path")" "$tmp"
    else
      chmod 0644 "$tmp"
    fi
    mv -f "$tmp" "$path" || die "writing $path failed"
  fi
  printf '::jade::file-changed %s\n' "$path"
fi
rm -f "$want"
"#,
                        data = b64(&bytes),
                        len = bytes.len()
                    );
                }
                None => s.push_str(
                    r#"if [ ! -e "$path" ]; then
  changed "create $path"
  if live; then mkdir -p -- "$(dirname -- "$path")" && : > "$path" || die "creating $path failed"; fi
  printf '::jade::file-changed %s\n' "$path"
fi
"#,
                ),
            }
        }
    }
    if f.mode.is_none() && f.owner.is_none() && f.group.is_none() {
        return Ok(s);
    }
    s.push_str("if [ -e \"$path\" ]; then\n");
    if let Some(mode) = &f.mode {
        let m = mode.trim_start_matches('0');
        let m = if m.is_empty() { "0" } else { m };
        let _ = write!(
            s,
            r#"  cur=$(stat -c %a "$path")
  if [ "$cur" != {m} ]; then changed "mode of $path: $cur -> "{m}; if live; then chmod {mode} "$path"; fi; fi
"#,
            m = q(m),
            mode = q(mode)
        );
    }
    if f.owner.is_some() || f.group.is_some() {
        let owner = f.owner.clone().unwrap_or_default();
        let group = f.group.clone().unwrap_or_default();
        let _ = write!(
            s,
            r#"  wo={owner}; wg={group}
  co=$(stat -c %U "$path"); cg=$(stat -c %G "$path")
  if {{ [ -n "$wo" ] && [ "$co" != "$wo" ]; }} || {{ [ -n "$wg" ] && [ "$cg" != "$wg" ]; }}; then
    changed "owner of $path: $co:$cg -> ${{wo:-$co}}:${{wg:-$cg}}"
    if live; then chown "${{wo:-$co}}:${{wg:-$cg}}" "$path" || die "chown $path failed"; fi
  fi
"#,
            owner = q(&owner),
            group = q(&group)
        );
    }
    s.push_str("fi\n");
    Ok(s)
}

fn ssh_server(c: &LinuxSshServer) -> String {
    let mut conf = String::from("# Managed by Jade. Local changes are overwritten.\n");
    if let Some(p) = c.port {
        let _ = writeln!(conf, "Port {p}");
    }
    for l in &c.listen {
        let _ = writeln!(conf, "ListenAddress {l}");
    }
    let yn = |b: bool| if b { "yes" } else { "no" };
    if let Some(p) = c.password_auth {
        let _ = writeln!(conf, "PasswordAuthentication {}", yn(p));
        if !p {
            conf.push_str("KbdInteractiveAuthentication no\n");
        }
    }
    if let Some(p) = c.pubkey_auth {
        let _ = writeln!(conf, "PubkeyAuthentication {}", yn(p));
    }
    if let Some(r) = c.root_login {
        let v = match r {
            RootLogin::Yes => "yes",
            RootLogin::No => "no",
            RootLogin::ProhibitPassword => "prohibit-password",
        };
        let _ = writeln!(conf, "PermitRootLogin {v}");
    }
    if !c.allow_users.is_empty() {
        let _ = writeln!(conf, "AllowUsers {}", c.allow_users.join(" "));
    }
    format!(
        r#"install={install}
sshd=$(command -v sshd 2>/dev/null || {{ [ -x /usr/sbin/sshd ] && echo /usr/sbin/sshd; }} || true)
if [ -z "$sshd" ]; then
  if [ "$install" = 0 ]; then die "OpenSSH server is not installed (set ssh_server.install: true)"; fi
  changed "install OpenSSH server"
  if ! live; then exit 0; fi
  case $(detect_pm) in
    apk|pacman) pm_install openssh ;;
    *) pm_install openssh-server ;;
  esac || die "installing OpenSSH server failed"
  sshd=$(command -v sshd 2>/dev/null || echo /usr/sbin/sshd)
fi
main=/etc/ssh/sshd_config
dropin=/etc/ssh/sshd_config.d/00-jade.conf
want={conf}
if ! grep -qiE '^[[:space:]]*Include[[:space:]]+/etc/ssh/sshd_config\.d/' "$main" 2>/dev/null; then
  changed "add sshd_config.d Include to $main"
  if live; then
    tmp=$(mktemp)
    {{ echo 'Include /etc/ssh/sshd_config.d/*.conf'; cat "$main"; }} > "$tmp" && cat "$tmp" > "$main"
    rm -f "$tmp"
  fi
fi
if [ "$(cat "$dropin" 2>/dev/null)" != "$want" ]; then
  changed "write $dropin"
  if live; then
    mkdir -p /etc/ssh/sshd_config.d
    old=$(mktemp); cp "$dropin" "$old" 2>/dev/null || : > "$old"
    printf '%s\n' "$want" > "$dropin"
    # sshd refuses every config without host keys, which some distributions
    # (Alpine) only make when the service first starts
    set -- /etc/ssh/ssh_host_*_key
    [ -e "$1" ] || ssh-keygen -A >/dev/null
    if ! "$sshd" -t 2>/tmp/jade-sshd.err; then
      if [ -s "$old" ]; then cat "$old" > "$dropin"; else rm -f "$dropin"; fi
      rm -f "$old"; die "sshd rejected the config: $(cat /tmp/jade-sshd.err)"
    fi
    rm -f "$old"
    reload=1
  fi
fi
if live; then
  case $(init_system) in
    systemd)
      unit=ssh; systemctl cat ssh.service >/dev/null 2>&1 || unit=sshd
      if systemctl is-active --quiet ssh.socket 2>/dev/null; then
        [ "${{reload:-0}}" = 1 ] && {{ systemctl daemon-reload; systemctl restart ssh.socket; }}
      else
        systemctl is-enabled --quiet "$unit" 2>/dev/null || {{ changed "enable $unit"; systemctl enable "$unit" 2>/dev/null; }}
        if ! systemctl is-active --quiet "$unit"; then changed "start $unit"; systemctl start "$unit"
        elif [ "${{reload:-0}}" = 1 ]; then systemctl reload "$unit" || systemctl restart "$unit"; fi
      fi ;;
    openrc)
      rc-update show default 2>/dev/null | grep -qw sshd || {{ changed "enable sshd"; rc-update add sshd default; }}
      if ! rc-service sshd status >/dev/null 2>&1; then changed "start sshd"; rc-service sshd start
      elif [ "${{reload:-0}}" = 1 ]; then rc-service sshd reload; fi ;;
    *)
      [ "${{reload:-0}}" = 1 ] && {{ service ssh reload 2>/dev/null || service sshd reload; }} ;;
  esac
fi
"#,
        install = u8::from(c.install),
        conf = q(conf.trim_end())
    )
}

fn service(name: &str, s: &Service) -> String {
    let enabled = match s.enabled {
        Some(true) => "1",
        Some(false) => "0",
        None => "",
    };
    let state = match s.state {
        Some(ServiceState::Running) => "running",
        Some(ServiceState::Stopped) => "stopped",
        None => "",
    };
    format!(
        r#"s={name}
want_enabled={enabled}
want_state={state}
restart={RESTART_PLACEHOLDER}
init=$(init_system)
exists() {{
  case $init in
    systemd) systemctl cat "$s" >/dev/null 2>&1 ;;
    openrc) [ -e "/etc/init.d/$s" ] ;;
    *) [ -e "/etc/init.d/$s" ] ;;
  esac
}}
if ! exists; then
  if live; then die "service $s does not exist"; fi
  changed "configure service $s (not installed yet)"; exit 0
fi
# systemd: `static`, `indirect` and `generated` units have no [Install]
# section (something else starts them), so "enabled" is already as good as it gets.
unit_state() {{ systemctl is-enabled "$s" 2>/dev/null; }}
is_enabled() {{
  case $init in
    systemd)
      case "$(unit_state)" in
        enabled|enabled-runtime|static|indirect|generated|transient|alias) return 0 ;;
        masked) die "$s is masked: unmask it with systemctl unmask $s" ;;
        *) return 1 ;;
      esac ;;
    openrc) rc-update show default 2>/dev/null | grep -qw "$s" ;;
    *) ls /etc/rc[2-5].d/S*"$s" >/dev/null 2>&1 ;;
  esac
}}
is_running() {{
  case $init in
    systemd) systemctl is-active --quiet "$s" ;;
    openrc) rc-service "$s" status >/dev/null 2>&1 ;;
    *) service "$s" status >/dev/null 2>&1 ;;
  esac
}}
svc() {{
  case $init in
    systemd) systemctl "$1" "$s" ;;
    openrc) case $1 in enable) rc-update add "$s" default ;; disable) rc-update del "$s" default ;; *) rc-service "$s" "$1" ;; esac ;;
    *) case $1 in enable) update-rc.d "$s" enable 2>/dev/null || chkconfig "$s" on ;; disable) update-rc.d "$s" disable 2>/dev/null || chkconfig "$s" off ;; *) service "$s" "$1" ;; esac ;;
  esac
}}
if [ "$want_enabled" = 1 ] && ! is_enabled; then changed "enable $s"; live && {{ svc enable || die "enabling $s failed"; }}; fi
can_disable() {{
  case $init in
    systemd) case "$(unit_state)" in enabled|enabled-runtime) return 0 ;; *) return 1 ;; esac ;;
    *) is_enabled ;;
  esac
}}
if [ "$want_enabled" = 0 ] && can_disable; then changed "disable $s"; live && {{ svc disable || die "disabling $s failed"; }}; fi
started=0
if [ "$want_state" = running ] && ! is_running; then changed "start $s"; started=1; live && {{ svc start || die "starting $s failed"; }}; fi
if [ "$want_state" = stopped ] && is_running; then changed "stop $s"; live && {{ svc stop || die "stopping $s failed"; }}; fi
if [ "$restart" = 1 ] && [ "$started" = 0 ] && [ "$want_state" != stopped ]; then
  changed "restart $s (config changed)"; live && {{ svc restart || die "restarting $s failed"; }}
fi
"#,
        name = q(name),
        enabled = q(enabled),
        state = q(state),
    )
}

fn exec(e: &LinuxExecDetailed) -> String {
    let mut inner = String::new();
    if let Some(cwd) = &e.cwd {
        let _ = write!(inner, "cd {} || exit 1; ", q(cwd));
    }
    if !e.env.is_empty() {
        inner.push_str("export");
        for (k, v) in &e.env {
            let _ = write!(inner, " {k}={}", q(v));
        }
        inner.push_str("; ");
    }
    inner.push_str(&e.run);

    let run_as = |cmd: &str| -> String {
        match &e.user {
            None => format!("sh -c {}", q(cmd)),
            Some(u) => format!(
                "if have runuser; then runuser -u {u} -- sh -c {c}; else su -s /bin/sh {u} -c {c}; fi",
                u = q(u),
                c = q(cmd)
            ),
        }
    };
    let mut s = String::new();
    if let Some(c) = &e.creates {
        let _ = writeln!(s, "if [ -e {c} ]; then exit 0; fi", c = q(c));
    }
    if let Some(u) = &e.unless {
        let _ = writeln!(s, "if ( {} ) >/dev/null 2>&1; then exit 0; fi", run_as(u));
    }
    let short: String = e.run.lines().next().unwrap_or("").chars().take(80).collect();
    let _ = writeln!(s, "changed {}", q(&format!("run: {short}")));
    let _ = writeln!(s, "if live; then {{ {}; }} || exit $?; fi", run_as(&inner));
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::local::LocalExec;
    use crate::transport::{Family, Privilege, Runner, ShellRunner};

    fn syntax_ok(script: &str) {
        let mut r = ShellRunner::new(LocalExec, Family::Linux, Privilege::None);
        let out = r.run_script(&format!("cat > /tmp/jade-syntax-$$.sh <<'JADE_SYNTAX_EOF'\n{script}\nJADE_SYNTAX_EOF\nsh -n /tmp/jade-syntax-$$.sh; r=$?; rm -f /tmp/jade-syntax-$$.sh; exit $r")).unwrap();
        assert!(out.success(), "syntax error:\n{}\n---\n{script}", out.stderr_str());
    }

    fn sample() -> LinuxOs {
        serde_json::from_value(serde_json::json!({
            "hostname": "web-01.lan",
            "timezone": "Europe/London",
            "packages": { "install": ["curl", "htop"], "remove": ["nano"], "upgrade": true },
            "groups": ["deploy"],
            "users": {
                "hazel": { "password": "pa'ss", "admin": true, "sudo_nopasswd": true, "groups": ["deploy"], "ssh_keys": ["ssh-ed25519 AAAA x"], "shell": "/bin/bash" },
                "old": { "state": "absent" },
                "svc": { "system": true, "password_hash": "$6$abc$def" }
            },
            "files": [
                { "path": "/etc/motd", "content": "hello 'world'\n", "mode": "0644", "owner": "root" },
                { "path": "/srv/app", "type": "directory" },
                { "path": "/tmp/gone", "state": "absent" }
            ],
            "ssh_server": { "port": 2222, "password_auth": false, "root_login": "prohibit-password", "listen": ["0.0.0.0"] },
            "services": { "nginx": { "enabled": true, "state": "running", "restart_on": ["/etc/motd"] } },
            "exec": ["echo hi", { "run": "make install", "user": "hazel", "cwd": "/srv/app", "env": { "A": "1" }, "creates": "/srv/app/done", "unless": "test -f /x" }]
        }))
        .unwrap()
    }

    #[test]
    fn every_step_is_valid_sh() {
        let os = sample();
        let steps = steps(&os, Path::new(".")).unwrap();
        assert_eq!(steps.len(), 14);
        for st in &steps {
            syntax_ok(&format!("{}{}", prelude(true), st.body));
        }
    }

    #[test]
    #[cfg(target_os = "linux")] // runs the Linux scripts on this machine
    fn exec_env_and_cwd() {
        let d = LinuxExecDetailed {
            run: "echo $A".into(),
            user: None,
            cwd: Some("/tmp".into()),
            env: [("A".to_string(), "x y".to_string())].into(),
            creates: None,
            unless: None,
        };
        let body = exec(&d);
        let mut r = ShellRunner::new(LocalExec, Family::Linux, Privilege::None);
        let out = r.run_script(&format!("{}{}", prelude(false), body)).unwrap();
        assert!(out.success(), "{}", out.stderr_str());
        assert!(out.stdout_str().contains("x y"), "{}", out.stdout_str());
    }

    #[test]
    #[cfg(target_os = "linux")] // runs the Linux scripts on this machine
    fn file_step_check_and_apply_locally() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/f.txt");
        let f = File {
            path: path.to_string_lossy().into(),
            state: Presence::Present,
            kind: FileType::File,
            content: Some("hello\n".into()),
            source: None,
            mode: Some("0600".into()),
            owner: None,
            group: None,
        };
        let body = file(&f, dir.path()).unwrap();
        let mut r = ShellRunner::new(LocalExec, Family::Linux, Privilege::None);
        let check = r.run_script(&format!("{}{}", prelude(true), body)).unwrap();
        assert!(check.stdout_str().contains("::jade::changed write"), "{}", check.stdout_str());
        assert!(!path.exists());
        let apply = r.run_script(&format!("{}{}", prelude(false), body)).unwrap();
        assert!(apply.success(), "{}", apply.stderr_str());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello\n");
        let again = r.run_script(&format!("{}{}", prelude(false), body)).unwrap();
        assert!(!again.stdout_str().contains("::jade::changed"), "{}", again.stdout_str());
    }
}
