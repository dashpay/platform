# Release keys

Enroll each release primary as a binary public keyring named
`<signer-id>.gpg`. Pin its uppercase primary fingerprint and the lowercase
hex of the signer's 32-byte SLH-DSA public key in
`src/update/release/policy.js`. Set `legacyPublisher: true` on a signer only
after the apt publisher has enrolled that primary. The verifier requires at
least one enrolled maintainer to approve the release manifest with both
OpenPGP and SLH-DSA.

During rotation, list both primary fingerprints under the same signer and name
each file `<signer-id>.<uppercase-primary-fingerprint>.gpg`. Each keyring
contains one primary. Either approval counts once for that signer. Coordinate
rotation of a legacy publisher key with the apt publisher before enrollment.
