export default function isOneOffContainer({ Labels: labels }) {
  if (typeof labels === 'string') {
    return labels.split(',').some((entry) => {
      const separator = entry.indexOf('=');
      return separator !== -1
        && entry.slice(0, separator).trim() === 'com.docker.compose.oneoff'
        && entry.slice(separator + 1).trim().toLowerCase() === 'true';
    });
  }

  if (labels && typeof labels === 'object') {
    const value = labels['com.docker.compose.oneoff'];
    return value === true || (typeof value === 'string' && value.trim().toLowerCase() === 'true');
  }

  return false;
}
