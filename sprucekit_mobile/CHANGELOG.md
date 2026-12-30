# Changelog

All SpruceKit Mobile SDKs and this plugin share one version. The `cd`
workflow adds an entry for each release, with the same notes as the GitHub
release: the merged PRs and the upstream dependencies that moved.

## 0.30.0

**Breaking release.** Read the changes below before you upgrade from 0.29.0.

<!-- Release notes generated using configuration in .github/release.yml at 6681db0e1d594bd55ec4f0a42ec8acdccdf3b4c3 -->

### What's Changed
#### Changes
* Validate OID4VP requests and send error responses to the verifier by @theosirian in https://github.com/spruceid/sprucekit-mobile/pull/465
* Accept X.509 verifiers with an unknown root as unverified by @Juliano1612 in https://github.com/spruceid/sprucekit-mobile/pull/469


**Full Changelog**: https://github.com/spruceid/sprucekit-mobile/compare/0.29.0...0.30.0

### Upstream dependencies

No git dependency changed.

## 0.29.0

**Breaking release.** Read the changes below before you upgrade from 0.28.0.

<!-- Release notes generated using configuration in .github/release.yml at d2f55c986ae594c297172f13153301aadb45bbe0 -->

### What's Changed
#### Dependency updates
* Bump quinn-proto from 0.11.14 to 0.11.19 in /rust by @dependabot[bot] in https://github.com/spruceid/sprucekit-mobile/pull/409
* Bump serde_with from 3.18.0 to 3.22.0 in /rust by @dependabot[bot] in https://github.com/spruceid/sprucekit-mobile/pull/410
* Bump the pub-minor-and-patch group across 1 directory with 2 updates by @dependabot[bot] in https://github.com/spruceid/sprucekit-mobile/pull/413
* Bump pigeon from 26.3.4 to 30.0.4 in /sprucekit_mobile by @dependabot[bot] in https://github.com/spruceid/sprucekit-mobile/pull/414
* Bump cupertino_icons from 1.0.8 to 2.0.0 in /sprucekit_mobile/example by @dependabot[bot] in https://github.com/spruceid/sprucekit-mobile/pull/418
* Bump permission_handler from 12.0.1 to 13.0.2 in /sprucekit_mobile/example by @dependabot[bot] in https://github.com/spruceid/sprucekit-mobile/pull/416
* Bump the github-actions group across 1 directory with 10 updates by @dependabot[bot] in https://github.com/spruceid/sprucekit-mobile/pull/412
* Bump the cargo-minor-and-patch group across 1 directory with 11 updates by @dependabot[bot] in https://github.com/spruceid/sprucekit-mobile/pull/427
* Bump rstest from 0.22.0 to 0.28.0 in /rust by @dependabot[bot] in https://github.com/spruceid/sprucekit-mobile/pull/419
* Bump share_plus from 10.1.4 to 13.3.1 in /sprucekit_mobile/example by @dependabot[bot] in https://github.com/spruceid/sprucekit-mobile/pull/415
* Bump app.rive:rive-android from 10.2.1 to 11.16.3 in /android by @dependabot[bot] in https://github.com/spruceid/sprucekit-mobile/pull/422
#### Changes
* Add cargo deny advisories to CI by @w4ll3 in https://github.com/spruceid/sprucekit-mobile/pull/406
* Export deny_permission on the v1 Holder by @leoliu-spruce in https://github.com/spruceid/sprucekit-mobile/pull/426
* Generate release notes with upstream dependency changes by @w4ll3 in https://github.com/spruceid/sprucekit-mobile/pull/425
* Contain per-file failures in pack loading by @theosirian in https://github.com/spruceid/sprucekit-mobile/pull/405
* Require user authentication for mDL device keys by @theosirian in https://github.com/spruceid/sprucekit-mobile/pull/404
* Ignore RUSTSEC-2026-0620 in cargo deny by @Juliano1612 in https://github.com/spruceid/sprucekit-mobile/pull/428
* Refuse non-https OID4VP request_uri/response_uri and Rust HTTP requests by @theosirian in https://github.com/spruceid/sprucekit-mobile/pull/407
* Bump serde_json to 1.0.157 by @leoliu-spruce in https://github.com/spruceid/sprucekit-mobile/pull/432
* Report mdoc validity from the document signer certificate too by @leoliu-spruce in https://github.com/spruceid/sprucekit-mobile/pull/431
* CRL-based revocation checking for mDL reader verification by @tensor-programming in https://github.com/spruceid/sprucekit-mobile/pull/430
* Zeroize credential secrets after use and expose wipe by @Juliano1612 in https://github.com/spruceid/sprucekit-mobile/pull/447
* Enforce DCQL selection rules and full SD-JWT disclosures in v1 responses by @theosirian in https://github.com/spruceid/sprucekit-mobile/pull/450
* Complete the OID4VCI authorization code flow from the callback URL by @theosirian in https://github.com/spruceid/sprucekit-mobile/pull/453
* Ci/cd release branches by @SeaSkyThe in https://github.com/spruceid/sprucekit-mobile/pull/458
* Showcase: follow the verifier's redirect_uri after presenting by @theosirian in https://github.com/spruceid/sprucekit-mobile/pull/449
* Add P-384 (ES384) CWT verification by @SeaSkyThe in https://github.com/spruceid/sprucekit-mobile/pull/460
* Mark a release as latest only when its version is the highest by @SeaSkyThe in https://github.com/spruceid/sprucekit-mobile/pull/461
* Add verify_issued_credential for issued credentials by @w4ll3 in https://github.com/spruceid/sprucekit-mobile/pull/464
* Validate x509 verifier chains against trusted roots by @theosirian in https://github.com/spruceid/sprucekit-mobile/pull/452
* Log steps and counts, not contents, in the Android SDK by @theosirian in https://github.com/spruceid/sprucekit-mobile/pull/454
* Expose trusted verifier roots in the Flutter plugin by @theosirian in https://github.com/spruceid/sprucekit-mobile/pull/455
* Surface reader identity and reader authentication for mDL presentation by @theosirian in https://github.com/spruceid/sprucekit-mobile/pull/434
* Keep a stray BLE central from ending an mDL presentation by @theosirian in https://github.com/spruceid/sprucekit-mobile/pull/435
* Accept DC API requests only from the system credential selector by @Juliano1612 in https://github.com/spruceid/sprucekit-mobile/pull/466
* Scope DC API presentations to the signed-in user by @Juliano1612 in https://github.com/spruceid/sprucekit-mobile/pull/467

### New Contributors
* @dependabot[bot] made their first contribution in https://github.com/spruceid/sprucekit-mobile/pull/409
* @tensor-programming made their first contribution in https://github.com/spruceid/sprucekit-mobile/pull/430

**Full Changelog**: https://github.com/spruceid/sprucekit-mobile/compare/0.28.0...0.29.0

### Upstream dependencies

- **spruceid/oid4vci-rs**: `oid4vci`: `490c135`, `e64ae8d` became `309dd3e`, `490c135`
- **spruceid/openid4vp**: `openid4vp`, `openid4vp-frontend`: branch skit-draft18-backport `253e5e5`, `995dc0e` became branch skit-draft18-backport `253e5e5`, `a3a1f7b`

## 0.28.0

- [Changes since 0.27.1](https://github.com/spruceid/sprucekit-mobile/compare/0.27.1...0.28.0)

## 0.27.1

- [Changes since 0.27.0](https://github.com/spruceid/sprucekit-mobile/compare/0.27.0...0.27.1)
