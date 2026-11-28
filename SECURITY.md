# Security

LiveMix is alpha software for live production. It handles stream keys, network sources and
control interfaces, so please report vulnerabilities privately.

- Use GitHub's **Report a vulnerability** option on the repository's Security tab, or contact the
  maintainer through the address on their GitHub profile.
- Do not open a public issue for a vulnerability, and do not include working stream keys, passwords
  or private media in any report.
- Include the LiveMix version, OS, and the steps to reproduce.

Areas that deserve particular care: stream and SRT credentials stored in presets, the local web and
Telestrator controller (loopback only), the timing-feed reader, and the import of presets, GT titles
and settings from other applications.

Only the latest alpha is supported.
