# Community compatibility and rights notice

Night Drive is an independent, open-source launcher and compatibility project. It is not a game, a game distribution service, or a source of game content. It is a user interface and a build of the [larp](https://github.com/larpcity/larp) compatibility layer. Users must independently obtain and provide their own lawfully acquired game files for personal use.

This repository and its maintainers do not provide, host, mirror, link to, or distribute proprietary game executables, game data, assets, keys, dumps, or proprietary SDK packages. Do not submit those materials in issues, pull requests, discussions, or other contributions. Contributions must contain only code and documentation that can be lawfully redistributed under the repository's licence.

The project is not affiliated with, endorsed by, sponsored by, or associated with any game's developer or publisher, or their subsidiaries. Any third-party product names are used only to identify compatibility targets and remain the property of their respective owners. No trademark or affiliation is claimed.

The compatibility layer is separate from the original game and does not replace the requirement to own or otherwise have lawful access to the software being used. Contributors must not add functionality intended to obtain, unlock, download, or redistribute proprietary game content.

## What this project does contain

Two things here are derived from the title, and both come from upstream larp rather than from this project:

- **Replacement shaders** (`vendor/larp/shaders/replace/`). Some entries are hand-written HLSL; others are adapted from the runtime's own translation of a title program. Each file records its own provenance in its header, and upstream's rule for the folder — that nothing derived from the title's files goes in beyond what the HLSL itself states — is kept unchanged. These carry no title code, assets, or data.
- **The title's executable name and console model names.** These appear where the launcher must identify a folder or a platform target. Upstream larp references the same executable name for the same purpose.

This project does not name, describe, or attribute the title it targets, and does not host any part of it.

## Copyright complaints

For copyright complaints concerning material hosted in this repository, use GitHub's [DMCA takedown process](https://docs.github.com/en/site-policy/content-removal-policies/dmca-takedown-policy). Do not use issues or pull requests to publish copyrighted material or personal information.
