# rj-home-skill

Personal, extensible Amazon Alexa Custom Skill for the **RJ Homelab**, starting with playing any music from YouTube (voice + CLI queue).

See [PROMPT.md](PROMPT.md) for the initial build specification, architecture, security requirements, and homelab network contract.

## Pre-wired endpoints (`setup-motog8power`)

- **Public Alexa webhook (Tailscale Funnel)**: `https://motog8power.bicolor-goanna.ts.net/alexa`
- **LAN Alexa / audio stream (Caddy, local Wi-Fi)**: `https://motog8power.bicolor-goanna.ts.net/alexa/*`
- **Private LAN API**: `http(s)://alexa.home.arpa` (`skill.home.arpa`)
- **Private Tailnet API**: `https://motog8power.bicolor-goanna.ts.net:9462`
- **Local backend bind**: `http://127.0.0.1:8787`
