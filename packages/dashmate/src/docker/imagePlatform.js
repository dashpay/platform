const imageManifestTypes = new Set([
  'application/vnd.oci.image.manifest.v1+json',
  'application/vnd.docker.distribution.manifest.v2+json',
]);

// Normalize OCI platform components using containerd's architecture aliases
// and default CPU variants. Missing OS or architecture cannot identify an image.
function normalizeImagePlatform(os, architecture, variant = '') {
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

// Engine metadata uses containerd's ARM64 aliases even when older Compose
// versions cannot parse those spellings in DOCKER_DEFAULT_PLATFORM.
function normalizeInspectedPlatform(os, architecture, variant) {
  let cpu = variant;
  if (typeof architecture === 'string' && ['arm64', 'aarch64'].includes(architecture.toLowerCase())
    && typeof variant === 'string') {
    if (variant.toLowerCase() === 'v8.0') {
      cpu = 'v8';
    } else if (['9', '9.0', 'v9.0'].includes(variant.toLowerCase())) {
      cpu = 'v9';
    }
  }
  return normalizeImagePlatform(os, architecture, cpu);
}

function specifiesVariant(platform) {
  return platform.variant || /^(armhf|armel)$/i.test(platform.architecture);
}

export function getInspectedImagePlatform(metadata) {
  // Engine may return the index descriptor even when inspecting a single platform.
  const descriptor = metadata?.Descriptor;
  const selected = imageManifestTypes.has(descriptor?.mediaType) ? descriptor.platform : undefined;
  const config = { os: metadata?.Os, architecture: metadata?.Architecture, variant: metadata?.Variant };
  const hasManifestPlatform = selected?.os && selected.architecture;
  const primary = hasManifestPlatform ? selected : config;
  const other = hasManifestPlatform ? config : selected;

  const platform = normalizeInspectedPlatform(primary.os, primary.architecture, primary.variant);
  if (!platform || !other) {
    return platform;
  }

  // Even an incomplete source can contradict the selected image. Fill absent
  // identity fields only for comparison; one source must identify the image itself.
  const corroborating = normalizeInspectedPlatform(
    other.os || primary.os,
    other.architecture || primary.architecture,
    other.variant,
  );
  if (!corroborating || platform.os !== corroborating.os || platform.architecture !== corroborating.architecture) {
    return undefined;
  }

  if (specifiesVariant(other) && platform.variant !== corroborating.variant) {
    if (specifiesVariant(primary) || !other.os || !other.architecture) {
      return undefined;
    }
    return corroborating;
  }
  return platform;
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
