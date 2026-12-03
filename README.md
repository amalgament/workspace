<p align="center"><img src=".github/readme/amalgament.png" alt="Amalgament" width="120"></p>

# Amalgament workspace

This is the source code of the Amalgament workspace: documents, chat,
email, calendar, CRM, databases, apps and AI agents in one place.

It is a modified version of [Macro](https://github.com/macro-inc/macro),
the open-source workspace built by Macro, Inc. Almost everything here is
Macro's work. Amalgament's changes add things like hosting the workspace on a
single server, metered AI through an AI gateway, custom connections to
outside apps, published apps and sites, and agency access.

## License

Licensed under the GNU Affero General Public License, version 3
([LICENSE.txt](LICENSE.txt)), the same license as Macro. All of Macro's
copyright notices are kept. If you run a modified version of this code as a
network service, the AGPL requires you to offer its source code to your users.

Each release of the hosted Amalgament workspace is published here as a tag
(for example `5.2.18-source`), so the code the service runs is always
available.

## Running it yourself

- Single-server install: [docs/amalgament-self-host.md](docs/amalgament-self-host.md)
- Database and backups: [docs/amalgament-host-postgres.md](docs/amalgament-host-postgres.md)
- Sandboxed agent egress: [docs/amalgament-sandbox-egress.md](docs/amalgament-sandbox-egress.md)
- Sign-in bridge for MCP clients: [docs/amalgament-identity-bridge.md](docs/amalgament-identity-bridge.md)
- Apps and sites: [docs/amalgament-built-things.md](docs/amalgament-built-things.md)
- Development setup (from Macro): [docs/development/running-locally.md](docs/development/running-locally.md)

Install scripts and settings live in `infra/amalgament`. Copy
`settings.example.json`, replace its placeholders with your own AWS account,
hostnames and keys, and publish your own model rates (`infra/amalgament/rates`).
No secrets or production settings are in this repository.

## What is not here

The account site, the marketing site and the hosted service's settings and
data are separate and are not part of this repository.

## Credit

Built on Macro by Macro, Inc. See the upstream project at
[github.com/macro-inc/macro](https://github.com/macro-inc/macro).
