# Accessibility

## Goal

We want Minagi and its project materials to become usable by people with
different abilities, input methods, languages, and assistive technologies.
Accessibility barriers are valid bugs or improvement proposals and should be
described without requiring someone to disclose a diagnosis or other personal
information.

These are community goals. They do not create a new confirmed product contract,
accessibility certification, or release gate. Product decisions remain governed
by [docs/product-decisions/OPERATING_RULES.md][operating-rules].

## Current scope and documented evidence

This section was checked against the repository and the published releases on
2027-01-02.

- The published Minagi 0.1.0 and 0.1.1 Developer Previews target x86-64 QEMU
  with q35, four virtual CPUs and 8 GiB of RAM. QEMU boots the Linux kernel
  directly. Physical PCs and other virtual machines are not claimed. See the
  [0.1 guide][release-guide].
- In the product code of v0.1.0 (build source `712d904b`), the desktop launcher
  moves between apps with Tab or the up and down arrow keys and opens an app
  with Enter or Space ([launcher code][launcher]). Apps open one at a time. The
  [known limitations (Japanese)][known-limitations] describe the same controls
  from the product code on `main` of 2026-12-12 (`b40b391f`). Neither was
  measured on the release image.
- You choose English or Japanese for the display during initial setup. The
  releases cannot save a later language or theme change in Settings, and
  Japanese IME input is unavailable.
- On `main`, host tests check that Desktop and Files draw the same focus ring
  in light and dark themes, and that representative Home and Search elements
  expose a role and a name. An automated QEMU test of a development image moves
  the desktop focus and opens each app with Tab and Enter only, in English and
  Japanese. These results are recorded in the
  [0.2 acceptance audit (Japanese)][audit] (items M07.01, M07.02, M07.04 and
  M28.11). They are not 0.2 release acceptance, and they do not show that
  assistive technology can read the interface.

The repository has not published a complete accessibility audit. The
following areas are unverified unless an owning acceptance document says
otherwise: screen-reader names, roles, and announcements; keyboard-only
navigation and focus order across the full interface; text scaling and contrast
modes; reduced motion; captions or text alternatives for audio; and
accessibility behavior on physical hardware.
Please treat unverified behavior as unknown rather than supported.

## Report a barrier

Use the [Bug report or Feature request form][issue-chooser]. Describe the
affected screen or task, the steps that lead to the barrier, what you expected,
and the environment (for example, host tooling or a Nagi guest in QEMU). Mention
an input method or assistive technology only if you are comfortable sharing it;
no diagnosis or personal details are needed.

Issues are public. Remove names, account details, private documents,
credentials, identifying local paths, chat identifiers, and any other private
material from descriptions, logs, and screenshots. For a community conduct
concern, follow [CODE_OF_CONDUCT.md][code-of-conduct]. For a security
vulnerability, follow [SECURITY.md][security] and do not disclose it in a
public issue.

## Contributing

See [CONTRIBUTING.md][contributing] for the contribution workflow. Accessibility
reports and suggestions are reviewed against the current specifications and
workstream ownership; a proposal is not an accepted feature until it is
reviewed and recorded through the normal decision process.

[operating-rules]: docs/product-decisions/OPERATING_RULES.md
[release-guide]: docs/releases/linux-0.1-preview.en.md
[known-limitations]: docs/developer-preview/known-limitations.md
[launcher]: https://github.com/Roy-To/NagiOS/blob/712d904b12cf95da424331487779d1fa15979eea/user/nagi-init/src/desktop_shell_model.rs
[audit]: docs/0.2/ACCEPTANCE_AUDIT_20261223.md
[issue-chooser]: https://github.com/Roy-To/NagiOS/issues/new/choose
[code-of-conduct]: CODE_OF_CONDUCT.md
[security]: SECURITY.md
[contributing]: CONTRIBUTING.md
