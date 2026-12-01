// Normalize OCI platform components using containerd's architecture aliases
// and default CPU variants. Missing OS or architecture cannot identify an image.
export function normalizeImagePlatform(os, architecture, variant = '') {
  if (typeof os !== 'string' || !/^[a-z0-9_-]+$/i.test(os)
    || typeof architecture !== 'string' || !/^[a-z0-9_-]+$/i.test(architecture)
    || typeof variant !== 'string' || /[^a-z0-9_-]/i.test(variant)) {
    return undefined;
  }

  let arch = architecture.toLowerCase();
  let cpu = variant.toLowerCase();
  switch (arch) {
    case 'i386':
      arch = '386';
      cpu = '';
      break;
    case 'x86_64':
    case 'x86-64':
    case 'amd64':
      arch = 'amd64';
      if (cpu === 'v1') {
        cpu = '';
      }
      break;
    case 'aarch64':
    case 'arm64':
      arch = 'arm64';
      if (cpu === '8' || cpu === 'v8') {
        cpu = '';
      }
      // Compose versions disagree on the numeric spelling of v9.
      if (cpu === '9') {
        return undefined;
      }
      break;
    case 'armhf':
    case 'armel':
      cpu = arch === 'armhf' ? 'v7' : 'v6';
      arch = 'arm';
      break;
    case 'arm':
      if (cpu === '') {
        cpu = 'v7';
      }
      if (['5', '6', '7', '8'].includes(cpu)) {
        cpu = `v${cpu}`;
      }
      break;
    default:
      break;
  }

  const osName = os.toLowerCase();
  return { os: osName === 'macos' ? 'darwin' : osName, architecture: arch, ...(cpu && { variant: cpu }) };
}

export function parseImagePlatform(value) {
  if (!value) {
    return undefined;
  }

  const parts = value.split('/');
  const [os, architecture, variant] = parts;
  const platform = normalizeImagePlatform(os, architecture, variant);
  if (!platform || parts.length > 3 || parts.includes('')) {
    throw new Error('Set DOCKER_DEFAULT_PLATFORM to an explicit os/arch[/variant] supported by Compose (for example linux/amd64 or linux/arm64/v9)');
  }
  return platform;
}

export function formatImagePlatform({ os, architecture, variant }) {
  return variant ? `${os}/${architecture}/${variant}` : `${os}/${architecture}`;
}
