// An ML_DSA_65_HASH256 identity key (FIPS 204, ML-DSA-65). The private key is the 32 byte
// seed of 0x2a bytes; the key data is the SHA-256 of the 1,952 byte public key that seed
// expands into (dpp's `KeyType::ML_DSA_65_HASH256.public_key_data_from_private_key_data`).
export const mlDsa65Hash256SeedHex = '2a'.repeat(32);
export const mlDsa65Hash256KeyDataHex = 'b7acce2ddb11f8cc1aa46e2bafac6eacfa2b732ef192bd636ad8d3a56d649c66';

// The public keys the same seed gives as an ML_DSA_44 key (1,312 bytes) and as an
// SLH_DSA_SHA2_128S key (32 bytes), from dpp's `ml_dsa_44::public_key_from_seed` and
// `slh_dsa_sha2_128s::public_key_from_seed`.
export const mlDsa44PublicKeyHex = [
  'db9ac67708f2ba0fac1f92bd802f9be89ecab966feef59872a1a9ac90b1111170a561290ae86b13968f2506023c014ba',
  '09fa449a26e4e9d35595e73986506cc8790e4d07a94d6c736f7ae78cc5e3e3cf025ce06a09252bef97fe92e94cbd107b',
  '1844d1a7c690d88bff9e9336f8f58e0bd5ee384de9c7ffbb149a6fcd87c77288601d8843e28e0c7a60149d02ebc57b18',
  '3c39888d98b61cd8ad48135ddb8a1666743bb689f44c1a92d52017b6a8fa493eeb839dffb086a9a6c399b194a52f0e41',
  '64c96ff8a2a54337de24350a866b5fe4195257778e72511221778f1eae5fa93ed3532f696b9b0767aded85f62ea31102',
  '7c7f5fc4182dcd2864b1c26bd6dcf72ebdedf70471327be0ea1c2ae53e46489c6dbefa512a78fdd7be0ad3ada16a7f7b',
  '1ece49817b44868a2cc234bfdba556c32cc92ec2c5e8a5d206f2e4ee372d41681e67d1b7e7b0061870c57f600fafca85',
  'f98aed8ce4ba76bba961f9ed56e563220d3ced853b6b28e7527da0e0912bc932a23c8bab811429bbb4d49b2770bcda44',
  'abb932b11c0a5866409fce39fed2b459c86c8f6e1ab0aefc5879503f4b21a49b4b2de6760c9b6aaf041144a656a26af3',
  '9f4578e1d482ddc1360ef751d9784b860ec373d415360fe99f32e126a2ac1243430e8bed1bc90b19b3d219c2712edcf8',
  '1c44b4331f6421088e662b695e1fd8fa5091f616ab60af70f159b63368f1ac60d77b279ed47ef7f24ec2044bb6c2bc76',
  'd933ecd568f7e663392afc1d335abac6c03670adf87747dde90052f5cd45f7d30f43a4dc3c500ceb658fce235c171240',
  'baca1b5a14733d774b9416c540f53eb83481afc98344b12a4309e6222b08d978430467497010314c6f6b8caf65361c21',
  '6106395275a67d7500dbc120f7918c6f8db7aa63fa965b4a22c70dc88f727d768ce2bfc7597fd470184e1c59a6b2e120',
  '4cc8c3d052c594d5771e0ccc8cfb191f47038b1c0672f07caf4747562d3d76a9816fb1def1391cf0f05fcdbf2a0eb6c2',
  '1ac24b26e74ee403133e80a79313ddb02c1fa386c6dd1d420195343e3a104aff6d60887f7304fa9e3bb59bb55f820dd8',
  '5b1445c54e9a38dc1c7f3b88eb36a9f48d13455e51c934825ff3cd8bedb2b5422344120399eef83a360b83440ebdd8ea',
  '6e01c95159e3735bb4408500caa785ca4049891c7331c4ea31ad9060ece768fd339e6904f88e27bad3b28845687be2cc',
  '9314f300fda56fe3ff2508e54c59123b068f86fe00213d5af8da1b1735423ed688f097c306dbc121b81f532fcaf872d9',
  'f80596642295d6e4bead478644081618ab903b39e9b5e7cc0b5f2742d8337b18d4ad4788db7443e946cafc1762a5da84',
  '070e8c2fd86d6c633f0b44ee234ba11b9e1440c94a08d0437015279690405353059020fd2f58f15dab18754177244adf',
  'b81ceab79c7840bf3884a3d364afc8c453a425fd8c5378eaa7445f8c6256bfbd03a66c53e8cf27e2c52f14ef3294afe7',
  '9cda408f5dff933ca0211a78a4e3be3d9a932558ed71ed19bbb57f87937fa3d4a78128491ff096a261045bdd186325c4',
  '2caa8c7564195a4d2499a1c17d21a52d1aacd221d9c8a1866963a20390f2fd43dcf56b308a1c01c38091fd3e04c12b69',
  '5de497d48bcc268d50cb0bed793b8e6937e8d533afd568521f1c9377a3804d38e785674d7ce868d289938e33dda6edc7',
  '6d25b15fcb38852b7803cfe62f08d9fbd070957c4e6f134973964c9dc009985c8501e7d8f72e7ec285d5289fdd07f64d',
  '62acaa9737b039efa7a9d1d175577c6bcf9dddcf692877af38e75263bebe2453155be61f0723c274388a532abe29dd70',
  '23e327085f4c9dda41839b7b3357ab9d',
].join('');
export const slhDsaSha2128sPublicKeyHex = '25b04896ae55e963567e353f2c0c5568e6d09d1e33d0561c8a9bf20be08b3d69';

// The compressed point of the ECDSA_P384 key whose 48 byte private key is 0x2a bytes (dpp's
// `ecdsa_p384::public_key_from_private_key`). An ML_DSA_65_ECDSA_P384 key of the 80 byte private
// key of 0x2a bytes is the ML-DSA-65 public key of the seed above followed by this point.
export const ecdsaP384PublicKeyHex = '03533ee5bf40ec2d67988b77f317489bb6df952925c709fc0381111a5956f2d7'
  + '58110e59d3d7c1729e2c0d70eaf773e612';

// The SHA-256 of the 2,001 byte ML_DSA_65_ECDSA_P384 public key of the 80 byte private key of
// 0x2a bytes, the ML-DSA-65 key followed by the point above (OpenSSL 4.1.0): the data of the
// ML_DSA_65_ECDSA_P384_HASH256 key of that private key.
export const compositeSha256Hex = '1e9637140bcc5282447a1bba62c46fab92f1edbca47f9f341978d051366b6a8a';
