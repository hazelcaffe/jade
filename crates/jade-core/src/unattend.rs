//! Unattended Windows installs: the `autounattend.xml` answer file, the
//! first-logon script that finishes the job, and the ISO that carries both.

use crate::spec::{Bios, DiskBus, Os, PveVmConfig, VmOsType, WindowsImage, WindowsInstall};

/// Written by the first-logon script when it is done. Its content is `ok`, or
/// the steps that failed.
pub const MARKER: &str = r"C:\ProgramData\Jade\installed";
pub const SCRIPT_NAME: &str = "jade-setup.ps1";

/// What goes on the answer disk.
pub struct Answer {
    pub xml: String,
    pub script: String,
}

impl Answer {
    pub fn iso(&self) -> Vec<u8> {
        crate::iso::build(
            "JADE_UNATTEND",
            &[("autounattend.xml", self.xml.as_bytes()), (SCRIPT_NAME, self.script.as_bytes())],
        )
    }
}

/// The ISO file name for VM `id`.
pub fn iso_file_name(id: u32) -> String {
    format!("jade-{id}-autounattend.iso")
}

/// Storage the answer ISO is uploaded to.
pub fn iso_storage(c: &PveVmConfig, w: &WindowsInstall) -> String {
    w.storage.clone().unwrap_or_else(|| match &c.vm.source {
        crate::spec::VmSource::Iso(i) => i.file.split(':').next().unwrap_or("local").to_string(),
        _ => "local".into(),
    })
}

pub fn iso_volume(c: &PveVmConfig, w: &WindowsInstall) -> String {
    format!("{}:iso/{}", iso_storage(c, w), iso_file_name(c.vm.id))
}

/// The computer name: `os.hostname`, else the VM name.
pub fn computer_name(c: &PveVmConfig) -> String {
    match &c.os {
        Some(Os::Windows(w)) if w.hostname.is_some() => w.hostname.clone().unwrap_or_default(),
        _ => c.vm.name.clone(),
    }
}

pub fn valid_computer_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 15
        && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && !n.chars().all(|c| c.is_ascii_digit())
}

/// virtio-win driver folders worth searching. An image given by name gets
/// exactly one: neighbours hold the same drivers, and Setup in current Windows 11
/// media stops with 0x80070103 when it is told to load a driver twice.
fn driver_dirs(c: &PveVmConfig, w: &WindowsInstall) -> Vec<&'static str> {
    let name = match &w.image {
        WindowsImage::Name(n) => n.to_ascii_lowercase(),
        WindowsImage::Index(_) => String::new(),
    };
    for (year, dir) in [("2025", "2k25"), ("2022", "2k22"), ("2019", "2k19"), ("2016", "2k16")] {
        if name.contains("server") && name.contains(year) {
            return vec![dir];
        }
    }
    // Windows 11 media before 24H2 still calls its images "Windows 10 ...", so the OS type decides.
    let client = name.starts_with("windows 10 ") || name.starts_with("windows 11 ");
    match crate::pve::vm::effective_os_type(c) {
        VmOsType::Win11 if client => vec!["w11"],
        VmOsType::Win10 if client => vec!["w10"],
        VmOsType::Win11 => vec!["w11", "2k25", "2k22"],
        VmOsType::Win10 => vec!["w10", "2k19", "2k16"],
        VmOsType::Win8 => vec!["w8.1", "2k12R2"],
        _ => vec!["w11", "2k25"],
    }
}

/// Microsoft's public setup keys (the KMS client keys, and the generic key
/// for Home): they pick the edition and get Windows installed, but do not
/// activate it. Matched on the image name, most specific first.
const GENERIC_KEYS: &[(&str, &str)] = &[
    ("server 2025 serverturbine", "XGN3F-F394H-FD2MY-PP6FD-8MCRC"),
    ("server 2025 serverdatacenter", "D764K-2NDRG-47T6Q-P8T8W-YP6DF"),
    ("server 2025 serverstandard", "TVRH6-WHNXV-R9WG3-9XRFY-MY832"),
    ("server 2022 serverdatacenter", "WX4NM-KYWYW-QJJR4-XV3QB-6VM33"),
    ("server 2022 serverstandard", "VDYBN-27WPP-V4HQT-9VMD4-VMK7H"),
    ("server 2019 serverdatacenter", "WMDGN-G9PQG-XVVXX-R3X43-63DFG"),
    ("server 2019 serverstandard", "N69G4-B89J2-4G8F4-WWYCC-J464C"),
    ("server 2016 serverdatacenter", "CB7KF-BWN84-R7R2Y-793K2-8XDDG"),
    ("server 2016 serverstandard", "WC2BQ-8NRM3-FDDYY-2BFGV-KHKQY"),
    ("pro for workstations", "NRG8B-VKK3Q-CXVCJ-9G2XF-6Q84J"),
    ("pro education", "6TP4R-GNPTD-KYYHQ-7B7DP-J447Y"),
    ("education n", "2WH4N-8QGBV-H22JP-CT43Q-MDWWJ"),
    ("education", "NW6C2-QMPVW-D7KKK-3GKT6-VCFB2"),
    ("enterprise", "NPPR9-FWDCX-D2C8J-H872K-2YT43"),
    ("pro n", "MH37W-N47XK-V7XM9-C7227-GCQG9"),
    ("pro", "W269N-WFGWX-YVC9B-4J6C9-T83GX"),
    ("home", "YTMG3-N6DKC-DKB77-7M9GH-8HVX7"),
];

/// The generic setup key for an image given by name. Server Core images
/// (`...Core`) take the same key as their edition.
pub fn generic_key(image: &WindowsImage) -> Option<&'static str> {
    let WindowsImage::Name(name) = image else { return None };
    let n = name.to_ascii_lowercase();
    let n = n.trim_end_matches("core");
    // Client names: match the edition word after "Windows 10/11".
    let edition = n.strip_prefix("windows 10 ").or_else(|| n.strip_prefix("windows 11 "));
    GENERIC_KEYS.iter().find_map(|(pat, key)| {
        let hit = match edition {
            Some(e) => e == *pat || (*pat == "home" && e.starts_with("home")),
            None => n.contains(pat) && pat.starts_with("server"),
        };
        hit.then_some(*key)
    })
}

/// Drive letters the virtio-win ISO might get in Windows PE.
const LETTERS: [char; 6] = ['D', 'E', 'F', 'G', 'H', 'I'];
const DRIVERS: [&str; 5] = ["vioscsi", "viostor", "NetKVM", "Balloon", "vioserial"];

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

fn ps_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn component(name: &str, body: &str) -> String {
    format!(
        "    <component name=\"{name}\" processorArchitecture=\"amd64\" publicKeyToken=\"31bf3856ad364e35\" language=\"neutral\" versionScope=\"nonSxS\">\n{body}    </component>\n"
    )
}

fn locale(w: &WindowsInstall, setup_ui: bool) -> String {
    let lang = xml_escape(&w.language);
    let kb = xml_escape(w.keyboard.as_deref().unwrap_or(&w.language));
    let mut s = String::new();
    if setup_ui {
        s.push_str(&format!("      <SetupUILanguage><UILanguage>{lang}</UILanguage></SetupUILanguage>\n"));
    }
    s.push_str(&format!(
        "      <InputLocale>{kb}</InputLocale>\n      <SystemLocale>{lang}</SystemLocale>\n      <UILanguage>{lang}</UILanguage>\n      <UserLocale>{lang}</UserLocale>\n"
    ));
    s
}

/// The `autounattend.xml` for a VM.
pub fn answer_xml(c: &PveVmConfig, w: &WindowsInstall) -> String {
    let uefi = crate::pve::vm::effective_bios(c) == Bios::Ovmf;
    let win11 = crate::pve::vm::effective_os_type(c) == VmOsType::Win11;
    let user = xml_escape(&w.admin.user);
    let pass = xml_escape(&w.admin.password);
    let builtin = w.admin.user.eq_ignore_ascii_case("Administrator");

    // windowsPE: language, drivers, disk, image, key.
    let mut pe = String::new();
    pe.push_str(&component("Microsoft-Windows-International-Core-WinPE", &locale(w, true)));

    let mut paths = String::new();
    let mut n = 0;
    let needs_storage_driver = c.vm.disks.first().is_some_and(|d| matches!(d.bus, DiskBus::Scsi | DiskBus::Virtio));
    for letter in LETTERS {
        for dir in driver_dirs(c, w) {
            for drv in DRIVERS {
                if drv == "viostor" && !needs_storage_driver {
                    continue;
                }
                n += 1;
                paths.push_str(&format!(
                    "        <PathAndCredentials wcm:action=\"add\" wcm:keyValue=\"{n}\"><Path>{letter}:\\{drv}\\{dir}\\amd64</Path></PathAndCredentials>\n"
                ));
            }
        }
    }
    pe.push_str(&component(
        "Microsoft-Windows-PnpCustomizationsWinPE",
        &format!("      <DriverPaths>\n{paths}      </DriverPaths>\n"),
    ));

    let (partitions, install_partition) = if uefi {
        (
            "          <CreatePartition wcm:action=\"add\"><Order>1</Order><Type>EFI</Type><Size>300</Size></CreatePartition>\n\
             \x20         <CreatePartition wcm:action=\"add\"><Order>2</Order><Type>MSR</Type><Size>16</Size></CreatePartition>\n\
             \x20         <CreatePartition wcm:action=\"add\"><Order>3</Order><Type>Primary</Type><Extend>true</Extend></CreatePartition>\n\
             \x20       </CreatePartitions>\n        <ModifyPartitions>\n\
             \x20         <ModifyPartition wcm:action=\"add\"><Order>1</Order><PartitionID>1</PartitionID><Format>FAT32</Format><Label>System</Label></ModifyPartition>\n\
             \x20         <ModifyPartition wcm:action=\"add\"><Order>2</Order><PartitionID>3</PartitionID><Format>NTFS</Format><Label>Windows</Label><Letter>C</Letter></ModifyPartition>\n",
            3,
        )
    } else {
        (
            "          <CreatePartition wcm:action=\"add\"><Order>1</Order><Type>Primary</Type><Size>500</Size></CreatePartition>\n\
             \x20         <CreatePartition wcm:action=\"add\"><Order>2</Order><Type>Primary</Type><Extend>true</Extend></CreatePartition>\n\
             \x20       </CreatePartitions>\n        <ModifyPartitions>\n\
             \x20         <ModifyPartition wcm:action=\"add\"><Order>1</Order><PartitionID>1</PartitionID><Format>NTFS</Format><Label>System Reserved</Label><Active>true</Active></ModifyPartition>\n\
             \x20         <ModifyPartition wcm:action=\"add\"><Order>2</Order><PartitionID>2</PartitionID><Format>NTFS</Format><Label>Windows</Label><Letter>C</Letter></ModifyPartition>\n",
            2,
        )
    };
    let (key, value) = match &w.image {
        WindowsImage::Index(i) => ("/IMAGE/INDEX", i.to_string()),
        WindowsImage::Name(n) => ("/IMAGE/NAME", xml_escape(n)),
    };
    // Without a key, Windows stops at a product key screen in OOBE.
    let setup_key = w.product_key.as_deref().or_else(|| generic_key(&w.image)).unwrap_or_default();
    let product_key = format!(
        "          <ProductKey><Key>{}</Key><WillShowUI>OnError</WillShowUI></ProductKey>\n",
        xml_escape(setup_key)
    );
    let mut run = String::new();
    if win11 {
        for (i, check) in
            ["BypassTPMCheck", "BypassSecureBootCheck", "BypassRAMCheck", "BypassCPUCheck", "BypassStorageCheck"]
                .iter()
                .enumerate()
        {
            run.push_str(&format!(
                "        <RunSynchronousCommand wcm:action=\"add\"><Order>{}</Order><Path>reg add HKLM\\SYSTEM\\Setup\\LabConfig /v {check} /t REG_DWORD /d 1 /f</Path></RunSynchronousCommand>\n",
                i + 1
            ));
        }
    }
    let run =
        if run.is_empty() { String::new() } else { format!("      <RunSynchronous>\n{run}      </RunSynchronous>\n") };
    pe.push_str(&component(
        "Microsoft-Windows-Setup",
        &format!(
            "{run}      <DiskConfiguration>\n        <Disk wcm:action=\"add\">\n          <DiskID>0</DiskID>\n          <WillWipeDisk>true</WillWipeDisk>\n        <CreatePartitions>\n{partitions}        </ModifyPartitions>\n        </Disk>\n      </DiskConfiguration>\n\
             \x20     <ImageInstall>\n        <OSImage>\n          <InstallFrom><MetaData wcm:action=\"add\"><Key>{key}</Key><Value>{value}</Value></MetaData></InstallFrom>\n\
             \x20         <InstallTo><DiskID>0</DiskID><PartitionID>{install_partition}</PartitionID></InstallTo>\n        </OSImage>\n      </ImageInstall>\n\
             \x20     <UserData>\n          <AcceptEula>true</AcceptEula>\n{product_key}      </UserData>\n"
        ),
    ));

    // specialize: name and time zone.
    let specialize = component(
        "Microsoft-Windows-Shell-Setup",
        &format!(
            "      <ComputerName>{}</ComputerName>\n      <TimeZone>{}</TimeZone>\n",
            xml_escape(&computer_name(c)),
            xml_escape(&w.timezone)
        ),
    );

    // oobeSystem: skip every screen, create the account, log on once to run
    // the setup script.
    let accounts = if builtin {
        format!(
            "        <AdministratorPassword><Value>{pass}</Value><PlainText>true</PlainText></AdministratorPassword>\n"
        )
    } else {
        format!(
            "        <AdministratorPassword><Value>{pass}</Value><PlainText>true</PlainText></AdministratorPassword>\n\
             \x20       <LocalAccounts>\n          <LocalAccount wcm:action=\"add\">\n            <Name>{user}</Name>\n            <Group>Administrators</Group>\n\
             \x20           <Password><Value>{pass}</Value><PlainText>true</PlainText></Password>\n          </LocalAccount>\n        </LocalAccounts>\n"
        )
    };
    let first_logon = format!(
        "cmd /c for %d in (D E F G H I J K L) do @if exist %d:\\{SCRIPT_NAME} powershell -NoProfile -ExecutionPolicy Bypass -File %d:\\{SCRIPT_NAME}"
    );
    let oobe = component("Microsoft-Windows-International-Core", &locale(w, false))
        + &component(
            "Microsoft-Windows-Shell-Setup",
            &format!(
                "      <OOBE>\n        <HideEULAPage>true</HideEULAPage>\n        <HideOEMRegistrationScreen>true</HideOEMRegistrationScreen>\n\
                 \x20       <HideOnlineAccountScreens>true</HideOnlineAccountScreens>\n        <HideWirelessSetupInOOBE>true</HideWirelessSetupInOOBE>\n\
                 \x20       <HideLocalAccountScreen>true</HideLocalAccountScreen>\n        <ProtectYourPC>3</ProtectYourPC>\n      </OOBE>\n\
                 \x20     <UserAccounts>\n{accounts}      </UserAccounts>\n\
                 \x20     <AutoLogon>\n        <Enabled>true</Enabled>\n        <LogonCount>1</LogonCount>\n        <Username>{user}</Username>\n\
                 \x20       <Password><Value>{pass}</Value><PlainText>true</PlainText></Password>\n      </AutoLogon>\n\
                 \x20     <FirstLogonCommands>\n        <SynchronousCommand wcm:action=\"add\"><Order>1</Order><CommandLine>{}</CommandLine><Description>Jade setup</Description></SynchronousCommand>\n      </FirstLogonCommands>\n\
                 \x20     <TimeZone>{}</TimeZone>\n",
                xml_escape(&first_logon),
                xml_escape(&w.timezone)
            ),
        );

    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!-- Written by Jade for VM {id}. -->\n\
         <unattend xmlns=\"urn:schemas-microsoft-com:unattend\" xmlns:wcm=\"http://schemas.microsoft.com/WMIConfig/2002/State\">\n\
         \x20 <settings pass=\"windowsPE\">\n{pe}  </settings>\n\
         \x20 <settings pass=\"specialize\">\n{specialize}  </settings>\n\
         \x20 <settings pass=\"oobeSystem\">\n{oobe}  </settings>\n</unattend>\n",
        id = c.vm.id
    )
}

/// The first-logon script. `macs[i]` is the MAC address of `net{i}`, used to
/// find the adapter a static IP belongs to.
pub fn setup_script(c: &PveVmConfig, w: &WindowsInstall, macs: &[Option<String>]) -> String {
    let mut s = String::from(
        "# Written by Jade. Runs once, at the first logon after Windows Setup.\n\
         $ErrorActionPreference = 'Stop'\n\
         $ProgressPreference = 'SilentlyContinue'\n\
         $jade = 'C:\\ProgramData\\Jade'\n\
         New-Item -ItemType Directory -Force -Path $jade | Out-Null\n\
         Start-Transcript -Path \"$jade\\install.log\" -Append | Out-Null\n\
         $failed = @()\n\
         function Step($name, [scriptblock]$body) {\n\
         \x20   Write-Output \"== $name\"\n\
         \x20   try { & $body } catch { Write-Output \"failed: $_\"; $script:failed += \"${name}: $_\" }\n\
         }\n\n\
         Step 'guest tools' {\n\
         \x20   $drive = Get-PSDrive -PSProvider FileSystem | Where-Object { Test-Path \"$($_.Root)virtio-win-guest-tools.exe\" } | Select-Object -First 1\n\
         \x20   if (-not $drive) { throw 'virtio-win ISO not found' }\n\
         \x20   $p = Start-Process -FilePath \"$($drive.Root)virtio-win-guest-tools.exe\" -ArgumentList '/install', '/quiet', '/norestart' -Wait -PassThru\n\
         \x20   if (-not (Get-Service QEMU-GA -ErrorAction SilentlyContinue)) {\n\
         \x20       Start-Process msiexec.exe -ArgumentList '/i', \"$($drive.Root)guest-agent\\qemu-ga-x86_64.msi\", '/qn', '/norestart' -Wait\n\
         \x20   }\n\
         \x20   if (-not (Get-Service QEMU-GA -ErrorAction SilentlyContinue)) { throw \"guest agent not installed (installer exit code $($p.ExitCode))\" }\n\
         \x20   Set-Service QEMU-GA -StartupType Automatic\n\
         \x20   Start-Service QEMU-GA\n\
         }\n\n",
    );

    let dns: Vec<String> = c.vm.dns.as_ref().map(|d| d.servers.clone()).unwrap_or_default();
    for (i, nic) in c.vm.network.iter().enumerate() {
        let v4 = nic.ip.as_deref().filter(|ip| ip.contains('/'));
        let v6 = nic.ip6.as_deref().filter(|ip| ip.contains('/'));
        if v4.is_none() && v6.is_none() {
            continue;
        }
        let Some(mac) = macs.get(i).cloned().flatten() else { continue };
        let mac = mac.to_ascii_uppercase().replace(':', "-");
        s.push_str(&format!(
            "Step 'net{i}' {{\n    $a = Get-NetAdapter | Where-Object {{ $_.MacAddress -eq {} }} | Select-Object -First 1\n    if (-not $a) {{ throw 'no adapter with MAC {mac}' }}\n",
            ps_quote(&mac)
        ));
        for (ip, gw, family) in [(v4, nic.gateway.as_deref(), "IPv4"), (v6, nic.gateway6.as_deref(), "IPv6")] {
            let Some(ip) = ip else { continue };
            let (addr, prefix) = ip.split_once('/').unwrap_or((ip, "24"));
            s.push_str(&format!(
                "    Set-NetIPInterface -InterfaceIndex $a.ifIndex -AddressFamily {family} -Dhcp Disabled\n\
                 \x20   Get-NetIPAddress -InterfaceIndex $a.ifIndex -AddressFamily {family} -PrefixOrigin Dhcp, Manual -ErrorAction SilentlyContinue | Remove-NetIPAddress -Confirm:$false\n\
                 \x20   Get-NetRoute -InterfaceIndex $a.ifIndex -AddressFamily {family} -DestinationPrefix {} -ErrorAction SilentlyContinue | Remove-NetRoute -Confirm:$false\n",
                if family == "IPv4" { "'0.0.0.0/0'" } else { "'::/0'" }
            ));
            s.push_str(&format!(
                "    New-NetIPAddress -InterfaceIndex $a.ifIndex -AddressFamily {family} -IPAddress {} -PrefixLength {prefix} | Out-Null\n",
                ps_quote(addr)
            ));
            // -DefaultGateway refuses a link-local IPv6 gateway (fe80::1); a route does not
            if let Some(gw) = gw {
                s.push_str(&format!(
                    "    New-NetRoute -InterfaceIndex $a.ifIndex -AddressFamily {family} -DestinationPrefix {} -NextHop {} | Out-Null\n",
                    if family == "IPv4" { "'0.0.0.0/0'" } else { "'::/0'" },
                    ps_quote(gw)
                ));
            }
        }
        if !dns.is_empty() {
            let list: Vec<String> = dns.iter().map(|d| ps_quote(d)).collect();
            s.push_str(&format!(
                "    Set-DnsClientServerAddress -InterfaceIndex $a.ifIndex -ServerAddresses @({})\n",
                list.join(", ")
            ));
        }
        s.push_str("}\n\n");
    }
    if let Some(search) = c.vm.dns.as_ref().and_then(|d| d.search.as_ref()) {
        let list: Vec<String> = search.split([' ', ',', ';']).filter(|x| !x.is_empty()).map(ps_quote).collect();
        s.push_str(&format!(
            "Step 'dns search' {{ Set-DnsClientGlobalSetting -SuffixSearchList @({}) }}\n\n",
            list.join(", ")
        ));
    }

    if w.winrm {
        s.push_str(
            "Step 'winrm' {\n\
             \x20   # Public networks block WinRM's own firewall rules. A network still\n\
             \x20   # being identified cannot be changed yet, so wait (but not forever).\n\
             \x20   for ($i = 0; $i -lt 24 -and (Get-NetConnectionProfile | Where-Object Name -like 'Identifying*'); $i++) { Start-Sleep 5 }\n\
             \x20   try { Get-NetConnectionProfile | Where-Object NetworkCategory -eq 'Public' | Set-NetConnectionProfile -NetworkCategory Private } catch { Write-Output \"network profile: $_\" }\n\
             \x20   Enable-PSRemoting -Force -SkipNetworkProfileCheck | Out-Null\n\
             \x20   $cert = New-SelfSignedCertificate -DnsName $env:COMPUTERNAME -CertStoreLocation Cert:\\LocalMachine\\My -NotAfter (Get-Date).AddYears(10)\n\
             \x20   Get-ChildItem WSMan:\\localhost\\Listener | Where-Object { $_.Keys -contains 'Transport=HTTPS' } | Remove-Item -Recurse -Force\n\
             \x20   New-Item -Path WSMan:\\localhost\\Listener -Transport HTTPS -Address * -CertificateThumbPrint $cert.Thumbprint -Force | Out-Null\n\
             \x20   Set-Item WSMan:\\localhost\\Service\\Auth\\Basic $true\n\
             \x20   if (-not (Get-NetFirewallRule -Name JadeWinRMHttps -ErrorAction SilentlyContinue)) {\n\
             \x20       New-NetFirewallRule -Name JadeWinRMHttps -DisplayName 'WinRM over HTTPS (Jade)' -Direction Inbound -Protocol TCP -LocalPort 5986 -Action Allow -Profile Any | Out-Null\n\
             \x20   }\n\
             \x20   New-ItemProperty -Path HKLM:\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\System -Name LocalAccountTokenFilterPolicy -Value 1 -PropertyType DWord -Force | Out-Null\n\
             }\n\n",
        );
    }

    s.push_str(
        "Step 'cleanup' {\n\
         \x20   $wl = 'HKLM:\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Winlogon'\n\
         \x20   Set-ItemProperty -Path $wl -Name AutoAdminLogon -Value '0'\n\
         \x20   Remove-ItemProperty -Path $wl -Name DefaultPassword, AutoLogonCount -ErrorAction SilentlyContinue\n\
         \x20   Get-ScheduledTask -TaskName ServerManager -ErrorAction SilentlyContinue | Disable-ScheduledTask | Out-Null\n\
         \x20   foreach ($f in 'C:\\Windows\\Panther\\unattend.xml', 'C:\\Windows\\Panther\\Unattend\\unattend.xml') { Remove-Item -Force -ErrorAction SilentlyContinue $f }\n\
         }\n\n\
         Stop-Transcript | Out-Null\n\
         $result = if ($failed.Count) { $failed -join \"`n\" } else { 'ok' }\n\
         Set-Content -Path \"$jade\\installed\" -Value $result -Encoding UTF8\n\
         shutdown.exe /l /f\n",
    );
    s
}

pub fn answer(c: &PveVmConfig, w: &WindowsInstall, macs: &[Option<String>]) -> Answer {
    Answer { xml: answer_xml(c, w), script: setup_script(c, w, macs) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(install: serde_json::Value) -> PveVmConfig {
        let v = serde_json::json!({
            "jade": 1,
            "pve": { "via": "api", "url": "https://pve:8006", "auth": { "type": "token", "id": "a@pam!b", "secret": "c" } },
            "vm": {
                "id": 9904, "name": "win-test", "memory": "4G",
                "source": { "type": "iso", "file": "local:iso/winserver-2025-x64.iso" },
                "install": install,
                "disks": [{ "storage": "local", "size": "64G" }],
                "network": [{ "bridge": "vmbr0", "ip": "192.168.0.240/24", "gateway": "192.168.0.67" }],
                "dns": { "servers": ["1.1.1.1"] }
            },
            "os": { "family": "windows", "hostname": "WIN-01" }
        });
        serde_json::from_value(v).unwrap()
    }

    fn install(c: &PveVmConfig) -> &WindowsInstall {
        c.vm.install.as_ref().and_then(|i| i.windows()).unwrap()
    }

    #[test]
    fn answer_file() {
        let c = cfg(serde_json::json!({
            "type": "windows", "image": "Windows Server 2025 ServerStandard",
            "admin": { "password": "p<&>'\"" }, "drivers": "local:iso/virtio-win.iso"
        }));
        let w = install(&c);
        assert_eq!(w.language, "en-US");
        assert_eq!(w.admin.user, "Administrator");
        let xml = answer_xml(&c, w);
        assert!(xml.contains("<Value>p&lt;&amp;&gt;&apos;&quot;</Value>"), "password escaped");
        assert!(xml.contains("<Key>/IMAGE/NAME</Key><Value>Windows Server 2025 ServerStandard</Value>"));
        assert!(xml.contains("<ComputerName>WIN-01</ComputerName>"));
        assert!(xml.contains("<Type>EFI</Type>"), "Windows defaults to UEFI");
        assert!(xml.contains(r"<Path>E:\vioscsi\2k25\amd64</Path>"));
        assert!(!xml.contains(r"\w11\"), "a named Server image only gets Server drivers");
        assert!(!xml.contains("<LocalAccounts>"), "the built-in Administrator needs no new account");
        assert!(xml.contains("BypassTPMCheck"));
        // Well-formed enough for a strict parser to walk.
        assert_eq!(xml.matches("<component ").count(), xml.matches("</component>").count());
        assert_eq!(xml.matches("<settings ").count(), 3);
    }

    #[test]
    fn local_admin_and_index() {
        let c = cfg(serde_json::json!({
            "type": "windows", "image": 6, "admin": { "user": "hazel", "password": "x" },
            "drivers": "local:iso/virtio-win.iso", "product_key": "VK7JG-NPHTM-C97JM-9MPGT-3V66T"
        }));
        let xml = answer_xml(&c, install(&c));
        assert!(xml.contains("<Key>/IMAGE/INDEX</Key><Value>6</Value>"));
        assert!(xml.contains("<Name>hazel</Name>") && xml.contains("<Username>hazel</Username>"));
        assert!(xml.contains("VK7JG-NPHTM-C97JM-9MPGT-3V66T"));
        assert!(xml.contains(r"\w11\amd64"));
    }

    #[test]
    fn named_client_image_gets_one_driver_folder() {
        for (os_type, image, dir) in
            [("win11", "Windows 11 Pro", "w11"), ("win11", "Windows 10 Pro", "w11"), ("win10", "Windows 10 Pro", "w10")]
        {
            let mut c = cfg(serde_json::json!({
                "type": "windows", "image": image, "admin": { "password": "x" }, "drivers": "local:iso/virtio-win.iso"
            }));
            c.vm.os_type = Some(serde_json::from_value(serde_json::json!(os_type)).unwrap());
            let xml = answer_xml(&c, install(&c));
            assert!(xml.contains(&format!(r"<Path>E:\vioscsi\{dir}\amd64</Path>")));
            assert_eq!(xml.matches(r"<Path>E:\vioscsi\").count(), 1);
        }
    }

    #[test]
    fn script_sets_static_ip_by_mac() {
        let c = cfg(serde_json::json!({
            "type": "windows", "image": 2, "admin": { "password": "x" }, "drivers": "local:iso/virtio-win.iso"
        }));
        let s = setup_script(&c, install(&c), &[Some("bc:24:11:aa:bb:cc".into())]);
        assert!(s.contains("$_.MacAddress -eq 'BC-24-11-AA-BB-CC'"));
        assert!(s.contains("-IPAddress '192.168.0.240' -PrefixLength 24 | Out-Null"));
        assert!(s.contains("-DestinationPrefix '0.0.0.0/0' -NextHop '192.168.0.67'"));
        assert!(s.contains("-ServerAddresses @('1.1.1.1')"));
        assert!(s.contains("Step 'winrm'"));
        assert!(!s.contains("password"), "the script never holds the password");
        let iso = answer(&c, install(&c), &[None]).iso();
        assert_eq!(iso.len() % 2048, 0);
        assert_eq!(iso_volume(&c, install(&c)), "local:iso/jade-9904-autounattend.iso");
    }

    #[test]
    fn generic_keys() {
        let k = |n: &str| generic_key(&WindowsImage::Name(n.into()));
        assert_eq!(k("Windows Server 2025 ServerStandard"), Some("TVRH6-WHNXV-R9WG3-9XRFY-MY832"));
        assert_eq!(k("Windows Server 2025 ServerStandardCore"), Some("TVRH6-WHNXV-R9WG3-9XRFY-MY832"));
        assert_eq!(k("Windows Server 2025 ServerDatacenter"), Some("D764K-2NDRG-47T6Q-P8T8W-YP6DF"));
        assert_eq!(k("Windows 10 Pro"), Some("W269N-WFGWX-YVC9B-4J6C9-T83GX"));
        assert_eq!(k("Windows 10 Pro N"), Some("MH37W-N47XK-V7XM9-C7227-GCQG9"));
        assert_eq!(k("Windows 10 Pro for Workstations"), Some("NRG8B-VKK3Q-CXVCJ-9G2XF-6Q84J"));
        assert_eq!(k("Windows 10 Home Single Language"), Some("YTMG3-N6DKC-DKB77-7M9GH-8HVX7"));
        assert_eq!(k("Windows 11 Education"), Some("NW6C2-QMPVW-D7KKK-3GKT6-VCFB2"));
        assert_eq!(k("Something Else"), None);
        assert_eq!(generic_key(&WindowsImage::Index(6)), None);
    }

    #[test]
    fn computer_names() {
        assert!(valid_computer_name("WIN-01"));
        assert!(!valid_computer_name("a-very-long-computer-name"));
        assert!(!valid_computer_name("win_01"));
        assert!(!valid_computer_name("1234"));
    }
}
