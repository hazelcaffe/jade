//! Windows steps, as Windows PowerShell 5.1 scripts.
//!
//! Locale-independent where it matters: built-in groups are found by SID
//! (Administrators = S-1-5-32-544), and the Remote Desktop firewall group by
//! its resource ID.

use std::fmt::Write as _;
use std::path::Path;

use base64::Engine as _;
use serde_json::Value;

use super::{RESTART_PLACEHOLDER, Step};
use crate::error::{Error, Result};
use crate::interp::resolve_path;
use crate::spec::*;

/// Quote for PowerShell single-quoted strings (all four single-quote characters double up).
pub fn q(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for c in s.chars() {
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}') {
            out.push(c);
        }
        out.push(c);
    }
    out.push('\'');
    out
}

fn list(items: &[String]) -> String {
    if items.is_empty() {
        "@()".into()
    } else {
        format!("@({})", items.iter().map(|s| q(s)).collect::<Vec<_>>().join(", "))
    }
}

pub fn prelude(check: bool) -> String {
    format!(
        r#"$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$JadeCheck = ${check}
function Changed([string]$m) {{ [Console]::Out.WriteLine("::jade::changed $m") }}
function NeedReboot {{ [Console]::Out.WriteLine('::jade::reboot') }}
function Live {{ -not $JadeCheck }}
function Test-Member([string]$group, [string]$user) {{
  $g = [ADSI]"WinNT://$env:COMPUTERNAME/$group,group"
  foreach ($m in @($g.psbase.Invoke('Members'))) {{
    $n = $m.GetType().InvokeMember('Name', 'GetProperty', $null, $m, $null)
    if ($n -eq $user) {{ return $true }}
  }}
  return $false
}}
function Get-AdminsGroup {{ (Get-LocalGroup -SID 'S-1-5-32-544').Name }}
trap {{ [Console]::Error.WriteLine("jade: $($_.Exception.Message)"); exit 1 }}
"#,
        check = if check { "true" } else { "false" }
    )
}

pub fn steps(os: &WindowsOs, base_dir: &Path) -> Result<Vec<Step>> {
    let mut steps = Vec::new();
    let mut push = |resource: String, body: String| {
        steps.push(Step { resource, body, restart_on: Vec::new(), keep_output: false });
    };
    if let Some(h) = &os.hostname {
        push("os/hostname".into(), hostname(h));
    }
    if let Some(tz) = &os.timezone {
        push("os/timezone".into(), timezone(tz));
    }
    for f in &os.features {
        push(format!("os/features/{f}"), feature(f));
    }
    for c in &os.capabilities {
        push(format!("os/capabilities/{c}"), capability(c));
    }
    if let Some(p) = &os.packages {
        push("os/packages".into(), packages(p));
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
    for r in &os.registry {
        push(format!("os/registry[{}\\{}]", r.key, r.name), registry(r).map_err(Error::other)?);
    }
    if let Some(s) = &os.ssh_server {
        push("os/ssh_server".into(), ssh_server(s));
    }
    if let Some(r) = &os.rdp {
        push("os/rdp".into(), rdp(r));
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
    format!(
        r#"$want = {h}
$pending = (Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\ComputerName\ComputerName').ComputerName
if ($pending -ne $want) {{
  Changed "computer name $env:COMPUTERNAME -> $want"
  if (Live) {{ Rename-Computer -NewName $want -Force -WarningAction SilentlyContinue }}
  NeedReboot
}} elseif ($env:COMPUTERNAME -ne $want) {{
  NeedReboot
}}
"#,
        h = q(h)
    )
}

fn timezone(tz: &str) -> String {
    format!(
        r#"$want = {tz}
$cur = (Get-TimeZone).Id
if ($cur -ne $want) {{
  $null = Get-TimeZone -Id $want
  Changed "time zone $cur -> $want"
  if (Live) {{ Set-TimeZone -Id $want }}
}}
"#,
        tz = q(tz)
    )
}

fn feature(f: &str) -> String {
    format!(
        r#"$name = {f}
if (Get-Command Install-WindowsFeature -ErrorAction SilentlyContinue) {{
  $feat = Get-WindowsFeature -Name $name
  if (-not $feat) {{ throw "unknown Windows feature $name (see Get-WindowsFeature)" }}
  if (-not $feat.Installed) {{
    Changed "install feature $name"
    if (Live) {{
      $r = Install-WindowsFeature -Name $name -IncludeManagementTools
      if (-not $r.Success) {{ throw "installing $name failed" }}
      if ($r.RestartNeeded -eq 'Yes') {{ NeedReboot }}
    }}
  }}
}} else {{
  $feat = Get-WindowsOptionalFeature -Online -FeatureName $name
  if (-not $feat) {{ throw "unknown optional feature $name (see Get-WindowsOptionalFeature -Online)" }}
  if ($feat.State -ne 'Enabled') {{
    Changed "enable optional feature $name"
    if (Live) {{
      $r = Enable-WindowsOptionalFeature -Online -FeatureName $name -All -NoRestart
      if ($r.RestartNeeded) {{ NeedReboot }}
    }}
  }}
}}
"#,
        f = q(f)
    )
}

fn capability(c: &str) -> String {
    format!(
        r#"$name = {c}
$cap = Get-WindowsCapability -Online -Name $name
if (-not $cap -or -not $cap.Name) {{ throw "unknown capability $name (see Get-WindowsCapability -Online)" }}
if ($cap.State -ne 'Installed') {{
  Changed "add capability $name"
  if (Live) {{
    $r = Add-WindowsCapability -Online -Name $name
    if ($r.RestartNeeded) {{ NeedReboot }}
  }}
}}
"#,
        c = q(c)
    )
}

fn packages(p: &WindowsPackages) -> String {
    match p.manager {
        WindowsPackageManager::Winget => format!(
            r#"$install = {install}
$remove = {remove}
$upgrade = ${upgrade}
$winget = (Get-Command winget.exe -ErrorAction SilentlyContinue).Source
if (-not $winget) {{
  # Not on PATH for SYSTEM / remote sessions: find the App Installer copy.
  $winget = Get-ChildItem "$env:ProgramFiles\WindowsApps\Microsoft.DesktopAppInstaller_*_x64__8wekyb3d8bbwe\winget.exe" -ErrorAction SilentlyContinue |
    Sort-Object FullName -Descending | Select-Object -First 1 -ExpandProperty FullName
}}
if (-not $winget) {{ throw 'winget not found. Install App Installer, or use packages.manager "choco"' }}
$common = @('--accept-source-agreements', '--disable-interactivity')
function Has([string]$id) {{ & $winget list --id $id --exact @common *> $null; return ($LASTEXITCODE -eq 0) }}
foreach ($id in $install) {{
  if (-not (Has $id)) {{
    Changed "install $id"
    if (Live) {{
      & $winget install --id $id --exact --silent --accept-package-agreements @common
      if ($LASTEXITCODE -ne 0) {{ throw "winget install $id failed ($LASTEXITCODE)" }}
    }}
  }}
}}
foreach ($id in $remove) {{
  if (Has $id) {{
    Changed "remove $id"
    if (Live) {{
      & $winget uninstall --id $id --exact --silent @common
      if ($LASTEXITCODE -ne 0) {{ throw "winget uninstall $id failed ($LASTEXITCODE)" }}
    }}
  }}
}}
if ($upgrade) {{
  $list = & $winget upgrade @common 2>$null | Out-String
  if ($list -match '\d+ upgrades? available') {{
    Changed "upgrade packages ($($Matches[0]))"
    if (Live) {{ & $winget upgrade --all --silent --accept-package-agreements @common }}
  }}
}}
"#,
            install = list(&p.install),
            remove = list(&p.remove),
            upgrade = if p.upgrade { "true" } else { "false" }
        ),
        WindowsPackageManager::Choco => format!(
            r#"$install = {install}
$remove = {remove}
$upgrade = ${upgrade}
$choco = (Get-Command choco.exe -ErrorAction SilentlyContinue).Source
if (-not $choco -and (Test-Path "$env:ProgramData\chocolatey\bin\choco.exe")) {{ $choco = "$env:ProgramData\chocolatey\bin\choco.exe" }}
if (-not $choco) {{
  Changed 'install Chocolatey'
  if (-not (Live)) {{ foreach ($id in $install) {{ Changed "install $id" }}; return }}
  [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor 3072
  Invoke-Expression ((New-Object Net.WebClient).DownloadString('https://community.chocolatey.org/install.ps1'))
  $choco = "$env:ProgramData\chocolatey\bin\choco.exe"
}}
function Has([string]$id) {{ $o = & $choco list --exact $id --limit-output 2>$null; return [bool]($o | Where-Object {{ $_ -like "$id|*" }}) }}
foreach ($id in $install) {{
  if (-not (Has $id)) {{
    Changed "install $id"
    if (Live) {{ & $choco install $id -y --no-progress; if ($LASTEXITCODE -notin 0, 1641, 3010) {{ throw "choco install $id failed ($LASTEXITCODE)" }}; if ($LASTEXITCODE -in 1641, 3010) {{ NeedReboot }} }}
  }}
}}
foreach ($id in $remove) {{
  if (Has $id) {{
    Changed "remove $id"
    if (Live) {{ & $choco uninstall $id -y --no-progress; if ($LASTEXITCODE -notin 0, 1605, 1614, 1641, 3010) {{ throw "choco uninstall $id failed ($LASTEXITCODE)" }} }}
  }}
}}
if ($upgrade) {{
  $old = & $choco outdated --limit-output 2>$null | Where-Object {{ $_ -match '\|' }}
  if ($old) {{
    Changed "upgrade $(@($old).Count) packages"
    if (Live) {{ & $choco upgrade all -y --no-progress }}
  }}
}}
"#,
            install = list(&p.install),
            remove = list(&p.remove),
            upgrade = if p.upgrade { "true" } else { "false" }
        ),
    }
}

fn group(g: &str) -> String {
    format!(
        r#"$g = {g}
if (-not (Get-LocalGroup -Name $g -ErrorAction SilentlyContinue)) {{
  Changed "create group $g"
  if (Live) {{ New-LocalGroup -Name $g | Out-Null }}
}}
"#,
        g = q(g)
    )
}

fn user(name: &str, u: &WindowsUser) -> String {
    let mut s = format!("$name = {}\n$user = Get-LocalUser -Name $name -ErrorAction SilentlyContinue\n", q(name));
    if u.state == Presence::Absent {
        s.push_str(
            r#"if ($user) {
  Changed "remove user $name"
  if (Live) { Remove-LocalUser -Name $name }
}
"#,
        );
        return s;
    }
    let pw = u.password.as_deref().map(q).unwrap_or_else(|| "$null".into());
    let _ = write!(
        s,
        r#"$pw = {pw}
$fullName = {full}
$desc = {desc}
$neverExpires = ${never}
$created = $false
if (-not $user) {{
  Changed "create user $name"
  $created = $true
  if (Live) {{
    $newUser = @{{ Name = $name; AccountNeverExpires = $true }}
    if ($pw) {{ $newUser.Password = ConvertTo-SecureString $pw -AsPlainText -Force }} else {{ $newUser.NoPassword = $true }}
    if ($fullName) {{ $newUser.FullName = $fullName }}
    if ($desc) {{ $newUser.Description = $desc }}
    if ($neverExpires -and $pw) {{ $newUser.PasswordNeverExpires = $true }}
    $user = New-LocalUser @newUser
  }}
}} else {{
  if ($fullName -and $user.FullName -ne $fullName) {{ Changed "full name of $name"; if (Live) {{ Set-LocalUser -Name $name -FullName $fullName }} }}
  if ($desc -and $user.Description -ne $desc) {{ Changed "description of $name"; if (Live) {{ Set-LocalUser -Name $name -Description $desc }} }}
  if ($neverExpires -and $user.PasswordExpires) {{ Changed "password of $name never expires"; if (Live) {{ Set-LocalUser -Name $name -PasswordNeverExpires $true }} }}
  if ($pw) {{
    Add-Type -AssemblyName System.DirectoryServices.AccountManagement
    $ctx = New-Object System.DirectoryServices.AccountManagement.PrincipalContext('Machine')
    if (-not $ctx.ValidateCredentials($name, $pw)) {{
      Changed "set password of $name"
      if (Live) {{ Set-LocalUser -Name $name -Password (ConvertTo-SecureString $pw -AsPlainText -Force) }}
    }}
  }}
}}
if ($created -and -not (Live)) {{ return }}
"#,
        pw = pw,
        full = u.full_name.as_deref().map(q).unwrap_or_else(|| "$null".into()),
        desc = u.description.as_deref().map(q).unwrap_or_else(|| "$null".into()),
        never = if u.password_never_expires { "true" } else { "false" },
    );
    let mut groups: Vec<String> = u.groups.iter().map(|g| q(g)).collect();
    if u.admin {
        groups.insert(0, "(Get-AdminsGroup)".into());
    }
    if !groups.is_empty() {
        let _ = write!(
            s,
            r#"foreach ($g in @({groups})) {{
  if (-not (Test-Member $g $name)) {{
    Changed "add $name to $g"
    if (Live) {{ Add-LocalGroupMember -Group $g -Member $name }}
  }}
}}
"#,
            groups = groups.join(", ")
        );
    }

    let begin = format!("# BEGIN jade keys for {name}");
    let end = format!("# END jade keys for {name}");
    let keys = list(&u.ssh_keys.iter().map(|k| k.trim().to_string()).collect::<Vec<_>>());
    let _ = write!(
        s,
        r#"$keys = {keys}
$begin = {begin}
$end = {end}
$admin = ${admin}
if ($admin) {{
  $file = "$env:ProgramData\ssh\administrators_authorized_keys"
}} else {{
  $sid = (Get-LocalUser -Name $name).SID.Value
  $prof = (Get-ItemProperty "HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\$sid" -ErrorAction SilentlyContinue).ProfileImagePath
  if (-not $prof) {{
    if ($keys.Count -gt 0) {{ [Console]::Out.WriteLine("note: $name has never logged in, so has no profile for authorized_keys yet; log in once and re-apply") }}
    return
  }}
  $file = Join-Path $prof '.ssh\authorized_keys'
}}
$lines = @()
if (Test-Path $file) {{ $lines = @(Get-Content -Path $file -Encoding UTF8) }}
$kept = New-Object System.Collections.Generic.List[string]
$cur = New-Object System.Collections.Generic.List[string]
$inBlock = $false
foreach ($l in $lines) {{
  if ($l -eq $begin) {{ $inBlock = $true; continue }}
  if ($l -eq $end) {{ $inBlock = $false; continue }}
  if ($inBlock) {{ $cur.Add($l) }} else {{ $kept.Add($l) }}
}}
if ((@($cur) -join "`n") -ne (@($keys) -join "`n")) {{
  Changed "authorized keys of $name ($($keys.Count) managed)"
  if (Live) {{
    $dir = Split-Path $file
    if (-not (Test-Path $dir)) {{ New-Item -ItemType Directory -Path $dir -Force | Out-Null }}
    if ($keys.Count -gt 0) {{ $kept.Add($begin); foreach ($k in $keys) {{ $kept.Add($k) }}; $kept.Add($end) }}
    [IO.File]::WriteAllText($file, ((@($kept) -join "`n") + "`n"), (New-Object Text.UTF8Encoding $false))
    if ($admin) {{
      # Windows OpenSSH ignores this file unless only Administrators and SYSTEM can access it.
      icacls.exe $file /inheritance:r /grant '*S-1-5-32-544:F' /grant '*S-1-5-18:F' | Out-Null
    }} else {{
      icacls.exe $file /inheritance:r /grant "${{name}}:F" /grant '*S-1-5-18:F' /grant '*S-1-5-32-544:F' | Out-Null
    }}
  }}
}}
"#,
        keys = keys,
        begin = q(&begin),
        end = q(&end),
        admin = if u.admin { "true" } else { "false" },
    );
    s
}

fn file(f: &File, base_dir: &Path) -> Result<String> {
    let mut s = format!("$path = {}\n", q(&f.path));
    if f.state == Presence::Absent {
        s.push_str(
            r#"if (Test-Path -LiteralPath $path) {
  Changed "remove $path"
  if (Live) { Remove-Item -LiteralPath $path -Recurse -Force }
  [Console]::Out.WriteLine("::jade::file-changed $path")
}
"#,
        );
        return Ok(s);
    }
    if f.kind == FileType::Directory {
        s.push_str(
            r#"if (-not (Test-Path -LiteralPath $path -PathType Container)) {
  Changed "create directory $path"
  if (Live) { New-Item -ItemType Directory -Path $path -Force | Out-Null }
  [Console]::Out.WriteLine("::jade::file-changed $path")
}
"#,
        );
        return Ok(s);
    }
    let data = match (&f.content, &f.source) {
        (Some(c), _) => Some(c.as_bytes().to_vec()),
        (None, Some(src)) => {
            let p = resolve_path(base_dir, src);
            Some(std::fs::read(&p).map_err(|e| Error::other(format!("cannot read {}: {e}", p.display())))?)
        }
        _ => None,
    };
    match data {
        Some(bytes) => {
            let _ = write!(
                s,
                r#"$want = [Convert]::FromBase64String('{b64}')
$same = $false
if (Test-Path -LiteralPath $path -PathType Leaf) {{
  $cur = [IO.File]::ReadAllBytes($path)
  $same = ($cur.Length -eq $want.Length) -and (-not (Compare-Object $cur $want -SyncWindow 0))
}}
if (-not $same) {{
  Changed "write $path ($($want.Length) bytes)"
  if (Live) {{
    $dir = Split-Path -Parent $path
    if ($dir -and -not (Test-Path -LiteralPath $dir)) {{ New-Item -ItemType Directory -Path $dir -Force | Out-Null }}
    [IO.File]::WriteAllBytes($path, $want)
  }}
  [Console]::Out.WriteLine("::jade::file-changed $path")
}}
"#,
                b64 = base64::engine::general_purpose::STANDARD.encode(&bytes)
            );
        }
        None => s.push_str(
            r#"if (-not (Test-Path -LiteralPath $path)) {
  Changed "create $path"
  if (Live) { New-Item -ItemType File -Path $path -Force | Out-Null }
  [Console]::Out.WriteLine("::jade::file-changed $path")
}
"#,
        ),
    }
    Ok(s)
}

/// The registry type for a value, inferred from the JSON if `kind` is unset.
pub fn registry_type(kind: Option<RegistryType>, v: &Value) -> std::result::Result<RegistryType, String> {
    let inferred = match v {
        Value::String(_) => RegistryType::String,
        Value::Number(n) if n.as_u64().is_some_and(|x| x <= u32::MAX as u64) => RegistryType::Dword,
        Value::Number(n) if n.as_i64().is_some() || n.as_u64().is_some() => RegistryType::Qword,
        Value::Array(a) if a.iter().all(Value::is_string) => RegistryType::MultiString,
        Value::Array(a) if a.iter().all(|x| x.as_u64().is_some_and(|b| b <= 255)) => RegistryType::Binary,
        _ => return Err("registry `value` must be a string, number, string array or byte array".into()),
    };
    let Some(k) = kind else { return Ok(inferred) };
    let ok = match k {
        RegistryType::String | RegistryType::ExpandString => v.is_string(),
        RegistryType::MultiString => v.as_array().is_some_and(|a| a.iter().all(Value::is_string)),
        RegistryType::Dword => {
            v.as_u64().is_some_and(|x| x <= u32::MAX as u64)
                || v.as_i64().is_some_and(|x| x >= i32::MIN as i64 && x < 0)
        }
        RegistryType::Qword => v.as_u64().is_some() || v.as_i64().is_some(),
        RegistryType::Binary => v.as_array().is_some_and(|a| a.iter().all(|x| x.as_u64().is_some_and(|b| b <= 255))),
    };
    if ok {
        Ok(k)
    } else {
        Err(format!("`value` does not fit type `{}`", serde_json::to_value(k).unwrap().as_str().unwrap()))
    }
}

fn registry(r: &RegistryValue) -> std::result::Result<String, String> {
    let mut s = format!("$key = {}\n$vname = {}\n", q(&r.key), q(&r.name));
    if r.state == Presence::Absent {
        s.push_str(
            r#"if ((Test-Path $key) -and ($null -ne (Get-Item $key).GetValue($vname, $null))) {
  Changed "remove $key\$vname"
  if (Live) { Remove-ItemProperty -Path $key -Name $vname }
}
"#,
        );
        return Ok(s);
    }
    let v = r.value.as_ref().ok_or("`value` is required")?;
    let kind = registry_type(r.kind, v)?;
    let (ps_type, ps_value, compare) = match kind {
        RegistryType::String => ("String", q(v.as_str().unwrap()), "[string]$cur -ceq [string]$want"),
        RegistryType::ExpandString => ("ExpandString", q(v.as_str().unwrap()), "[string]$cur -ceq [string]$want"),
        RegistryType::MultiString => (
            "MultiString",
            format!(
                "[string[]]{}",
                list(&v.as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect::<Vec<_>>())
            ),
            "(@($cur) -join \"`0\") -ceq (@($want) -join \"`0\")",
        ),
        RegistryType::Dword => {
            // Registry DWORDs are read back as Int32.
            let n = v.as_i64().unwrap_or_else(|| v.as_u64().unwrap() as i64);
            let as_i32 = if n > i32::MAX as i64 { (n as u32) as i32 } else { n as i32 };
            ("DWord", format!("[int]{as_i32}"), "[int64]$cur -eq [int64]$want")
        }
        RegistryType::Qword => {
            let n = v.as_i64().unwrap_or_else(|| v.as_u64().unwrap() as i64);
            ("QWord", format!("[long]{n}"), "[int64]$cur -eq [int64]$want")
        }
        RegistryType::Binary => (
            "Binary",
            format!("[byte[]]@({})", v.as_array().unwrap().iter().map(|x| x.to_string()).collect::<Vec<_>>().join(",")),
            "(@($cur) -join ',') -eq (@($want) -join ',')",
        ),
    };
    let _ = write!(
        s,
        r#"$want = {ps_value}
$kind = '{ps_type}'
$exists = Test-Path $key
$cur = $null; $curKind = $null
if ($exists) {{
  $item = Get-Item $key
  $cur = $item.GetValue($vname, $null, 'DoNotExpandEnvironmentNames')
  if ($null -ne $cur) {{ $curKind = $item.GetValueKind($vname).ToString() }}
}}
if (-not $exists) {{ Changed "create key $key"; if (Live) {{ New-Item -Path $key -Force | Out-Null }} }}
if ($null -eq $cur -or $curKind -ne $kind -or -not ({compare})) {{
  Changed "set $key\$vname"
  if (Live) {{ New-ItemProperty -Path $key -Name $vname -PropertyType $kind -Value $want -Force | Out-Null }}
}}
"#
    );
    Ok(s)
}

fn ssh_server(c: &WindowsSshServer) -> String {
    let mut lines = Vec::new();
    if let Some(p) = c.port {
        lines.push(format!("Port {p}"));
    }
    let yn = |b: bool| if b { "yes" } else { "no" };
    if let Some(p) = c.password_auth {
        lines.push(format!("PasswordAuthentication {}", yn(p)));
    }
    if let Some(p) = c.pubkey_auth {
        lines.push(format!("PubkeyAuthentication {}", yn(p)));
    }
    let shell = match c.default_shell {
        Some(WindowsShell::Powershell) => "'C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe'",
        Some(WindowsShell::Cmd) => "''",
        None => "$null",
    };
    format!(
        r#"$block = {block}
$port = {port}
$firewall = ${firewall}
$shell = {shell}
if (-not (Get-Service sshd -ErrorAction SilentlyContinue)) {{
  Changed 'install OpenSSH Server'
  if (-not (Live)) {{ return }}
  Add-WindowsCapability -Online -Name 'OpenSSH.Server~~~~0.0.1.0' | Out-Null
}}
$cfg = "$env:ProgramData\ssh\sshd_config"
if (-not (Test-Path $cfg)) {{
  # sshd writes its default config and host keys on first start.
  if (Live) {{ Start-Service sshd; Stop-Service sshd }}
}}
$restart = $false
if (Test-Path $cfg) {{
  $text = [IO.File]::ReadAllText($cfg)
  $rest = [regex]::Replace($text, '(?s)^# BEGIN jade\r?\n.*?# END jade\r?\n', '')
  $managed = if ($block) {{ ('# BEGIN jade' + "`n$block`n" + '# END jade' + "`n") }} else {{ '' }}
  $new = $managed + $rest
  if ($new -ne $text) {{
    Changed 'update sshd_config'
    if (Live) {{
      [IO.File]::WriteAllText($cfg, $new, (New-Object Text.UTF8Encoding $false))
      $test = & "$env:WINDIR\System32\OpenSSH\sshd.exe" -t 2>&1
      if ($LASTEXITCODE -ne 0) {{ [IO.File]::WriteAllText($cfg, $text, (New-Object Text.UTF8Encoding $false)); throw "sshd rejected the config: $test" }}
      $restart = $true
    }}
  }}
}}
if ($null -ne $shell) {{
  $cur = (Get-ItemProperty 'HKLM:\SOFTWARE\OpenSSH' -Name DefaultShell -ErrorAction SilentlyContinue).DefaultShell
  if ($shell -eq '' -and $cur) {{ Changed 'default SSH shell -> cmd'; if (Live) {{ Remove-ItemProperty 'HKLM:\SOFTWARE\OpenSSH' -Name DefaultShell }} }}
  elseif ($shell -ne '' -and $cur -ne $shell) {{
    Changed 'default SSH shell -> PowerShell'
    if (Live) {{ if (-not (Test-Path 'HKLM:\SOFTWARE\OpenSSH')) {{ New-Item 'HKLM:\SOFTWARE\OpenSSH' -Force | Out-Null }}; New-ItemProperty 'HKLM:\SOFTWARE\OpenSSH' -Name DefaultShell -Value $shell -PropertyType String -Force | Out-Null }}
  }}
}}
$svc = Get-Service sshd -ErrorAction SilentlyContinue
if ($svc) {{
  if ($svc.StartType -ne 'Automatic') {{ Changed 'sshd starts automatically'; if (Live) {{ Set-Service sshd -StartupType Automatic }} }}
  if ($svc.Status -ne 'Running') {{ Changed 'start sshd'; if (Live) {{ Start-Service sshd }} }}
  elseif ($restart) {{ Restart-Service sshd -Force }}
}}
if ($firewall) {{
  $rule = Get-NetFirewallRule -Name 'Jade-OpenSSH' -ErrorAction SilentlyContinue
  if (-not $rule) {{
    Changed "allow TCP $port in Windows Firewall"
    if (Live) {{ New-NetFirewallRule -Name 'Jade-OpenSSH' -DisplayName 'OpenSSH Server (Jade)' -Direction Inbound -Protocol TCP -LocalPort $port -Action Allow | Out-Null }}
  }} elseif (($rule | Get-NetFirewallPortFilter).LocalPort -ne "$port") {{
    Changed "firewall SSH port -> $port"
    if (Live) {{ $rule | Get-NetFirewallPortFilter | Set-NetFirewallPortFilter -LocalPort $port }}
  }}
}}
"#,
        block = q(&lines.join("\n")),
        port = c.port.unwrap_or(22),
        firewall = if c.firewall { "true" } else { "false" },
        shell = shell,
    )
}

fn rdp(r: &Rdp) -> String {
    format!(
        r#"$enabled = ${enabled}
$nla = ${nla}
$firewall = ${firewall}
$ts = 'HKLM:\System\CurrentControlSet\Control\Terminal Server'
$deny = if ($enabled) {{ 0 }} else {{ 1 }}
if ((Get-ItemProperty $ts).fDenyTSConnections -ne $deny) {{
  Changed $(if ($enabled) {{ 'enable Remote Desktop' }} else {{ 'disable Remote Desktop' }})
  if (Live) {{ Set-ItemProperty $ts -Name fDenyTSConnections -Value $deny }}
}}
$tcp = "$ts\WinStations\RDP-Tcp"
$want = if ($nla) {{ 1 }} else {{ 0 }}
if ((Get-ItemProperty $tcp).UserAuthentication -ne $want) {{
  Changed "RDP network level authentication -> $nla"
  if (Live) {{ Set-ItemProperty $tcp -Name UserAuthentication -Value $want }}
}}
if ($firewall) {{
  # '@FirewallAPI.dll,-28752' is the Remote Desktop rule group in every language.
  $rules = Get-NetFirewallRule -Group '@FirewallAPI.dll,-28752' -ErrorAction SilentlyContinue
  $wantFw = if ($enabled) {{ 'True' }} else {{ 'False' }}
  if ($rules | Where-Object {{ $_.Enabled.ToString() -ne $wantFw }}) {{
    Changed "Remote Desktop firewall rules -> $wantFw"
    if (Live) {{ if ($enabled) {{ $rules | Enable-NetFirewallRule }} else {{ $rules | Disable-NetFirewallRule }} }}
  }}
}}
"#,
        enabled = if r.enabled { "true" } else { "false" },
        nla = if r.nla { "true" } else { "false" },
        firewall = if r.firewall { "true" } else { "false" },
    )
}

fn service(name: &str, s: &Service) -> String {
    let enabled = match s.enabled {
        Some(true) => "'Automatic'",
        Some(false) => "'Manual'",
        None => "$null",
    };
    let state = match s.state {
        Some(ServiceState::Running) => "'Running'",
        Some(ServiceState::Stopped) => "'Stopped'",
        None => "$null",
    };
    format!(
        r#"$name = {name}
$startType = {enabled}
$state = {state}
$restart = {RESTART_PLACEHOLDER}
$svc = Get-Service -Name $name -ErrorAction SilentlyContinue
if (-not $svc) {{
  if (Live) {{ throw "service $name does not exist" }}
  Changed "configure service $name (not installed yet)"; return
}}
if ($startType -and $svc.StartType.ToString() -ne $startType -and -not ($startType -eq 'Automatic' -and $svc.StartType.ToString() -eq 'AutomaticDelayedStart')) {{
  Changed "start type of $name -> $startType"
  if (Live) {{ Set-Service -Name $name -StartupType $startType }}
}}
$started = $false
if ($state -eq 'Running' -and $svc.Status -ne 'Running') {{ Changed "start $name"; $started = $true; if (Live) {{ Start-Service -Name $name }} }}
if ($state -eq 'Stopped' -and $svc.Status -ne 'Stopped') {{ Changed "stop $name"; if (Live) {{ Stop-Service -Name $name -Force }} }}
if ($restart -eq 1 -and -not $started -and $state -ne 'Stopped') {{ Changed "restart $name (config changed)"; if (Live) {{ Restart-Service -Name $name -Force }} }}
"#,
        name = q(name),
    )
}

fn exec(e: &WindowsExecDetailed) -> String {
    let mut s = String::new();
    if let Some(c) = &e.creates {
        let _ = writeln!(s, "if (Test-Path -LiteralPath {}) {{ return }}", q(c));
    }
    if let Some(u) = &e.unless {
        let _ = write!(
            s,
            r#"$skip = $false
try {{
  $global:LASTEXITCODE = 0
  $r = & {{ {u} }} 2>$null
  $last = @($r) | Select-Object -Last 1
  $skip = ($LASTEXITCODE -eq 0) -and ($null -eq $last -or ($last -isnot [bool]) -or $last)
}} catch {{ $skip = $false }}
if ($skip) {{ return }}
"#
        );
    }
    let short: String = e.run.lines().next().unwrap_or("").chars().take(80).collect();
    let _ = writeln!(s, "Changed {}", q(&format!("run: {short}")));
    s.push_str("if (-not (Live)) { return }\n");
    for (k, v) in &e.env {
        let _ = writeln!(s, "[Environment]::SetEnvironmentVariable({}, {}, 'Process')", q(k), q(v));
    }
    if let Some(cwd) = &e.cwd {
        let _ = writeln!(s, "Set-Location -LiteralPath {}", q(cwd));
    }
    match e.shell.unwrap_or(WindowsShell::Powershell) {
        WindowsShell::Powershell => {
            let _ = write!(
                s,
                "$global:LASTEXITCODE = 0\n& {{\n{}\n}} | Out-Host\nif ($LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }}\n",
                e.run
            );
        }
        WindowsShell::Cmd => {
            let _ = write!(
                s,
                "cmd.exe /d /c {} | Out-Host\nif ($LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }}\n",
                q(&e.run)
            );
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn quoting() {
        assert_eq!(q("it's"), "'it''s'");
        assert_eq!(q("a\u{2019}b"), "'a\u{2019}\u{2019}b'");
    }

    #[test]
    fn registry_inference() {
        assert_eq!(registry_type(None, &json!(1)).unwrap(), RegistryType::Dword);
        assert_eq!(registry_type(None, &json!(5_000_000_000u64)).unwrap(), RegistryType::Qword);
        assert_eq!(registry_type(None, &json!("x")).unwrap(), RegistryType::String);
        assert_eq!(registry_type(None, &json!(["a", "b"])).unwrap(), RegistryType::MultiString);
        assert_eq!(registry_type(None, &json!([1, 2, 255])).unwrap(), RegistryType::Binary);
        assert!(registry_type(Some(RegistryType::Dword), &json!("x")).is_err());
        assert!(registry_type(None, &json!({"a": 1})).is_err());
    }

    #[test]
    fn builds_all_steps() {
        let os: WindowsOs = serde_json::from_value(json!({
            "hostname": "WIN-01",
            "timezone": "GMT Standard Time",
            "features": ["Web-Server"],
            "capabilities": ["OpenSSH.Server~~~~0.0.1.0"],
            "packages": { "manager": "choco", "install": ["git"] },
            "users": { "hazel": { "password": "P@ss'word1", "admin": true, "groups": ["Remote Desktop Users"], "ssh_keys": ["ssh-ed25519 AAAA x"] } },
            "files": [{ "path": "C:\\jade\\hello.txt", "content": "hi" }],
            "registry": [{ "key": "HKLM:\\SOFTWARE\\Jade", "name": "Managed", "value": 1 }],
            "ssh_server": { "port": 22, "default_shell": "powershell" },
            "rdp": { "enabled": true },
            "services": { "W3SVC": { "enabled": true, "state": "running" } },
            "exec": ["Get-Date", { "run": "echo hi", "shell": "cmd", "creates": "C:\\x" }]
        }))
        .unwrap();
        let s = steps(&os, Path::new(".")).unwrap();
        assert_eq!(s.len(), 13);
        let user = &s.iter().find(|x| x.resource == "os/users/hazel").unwrap().body;
        assert!(user.contains("'P@ss''word1'"));
        assert!(user.contains("administrators_authorized_keys"));
        // Balanced braces are a cheap sanity check without a PowerShell parser.
        for st in &s {
            let opens = st.body.matches('{').count();
            let closes = st.body.matches('}').count();
            assert_eq!(opens, closes, "unbalanced braces in {}:\n{}", st.resource, st.body);
        }
    }
}
