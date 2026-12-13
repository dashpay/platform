# Release keys

Enroll each dedicated release primary as a binary public keyring named
`<signer-id>.gpg`. Pin its uppercase primary fingerprint and the lowercase
hex of the signer's 32-byte SLH-DSA public key in
`src/update/release/policy.js`. Set `legacyPublisher: true` on a signer only
after the apt publisher has enrolled that primary. The verifier requires two
distinct enrolled signers before it approves a package.
