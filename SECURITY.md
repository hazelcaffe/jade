# Security

Jade handles credentials (SSH keys, Proxmox tokens, Windows passwords), so
please report security problems privately: use
[GitHub's private vulnerability reporting](https://github.com/hazelcaffe/jade/security/advisories/new)
rather than a public issue.

Some things to be aware of when using Jade:
- Put secrets in environment variables or files and reference them with
  `${env:NAME}` or `${file:path}`, not in configs you commit.
- For an unattended Windows install, the answer ISO holds the admin password
  in plain text while Windows installs. Jade deletes it when the install
  finishes; if an install fails, `jade destroy` removes it.
- WinRM set up by an unattended install uses a self-signed certificate.
  Use `verify_tls: false` only on networks you trust.
