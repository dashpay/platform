/**
 * The identity rows of Settings > State transitions. As in KotlinExampleApp,
 * each row opens the regular screen that sends the transition, so every
 * call keeps one button in the app.
 */
import React from 'react';
import { Section } from '../../components/fields';
import { Link } from './rows';

export function IdentityTransitionsScreen() {
  return (
    <Section
      title="Identity transitions"
      note="Each opens the screen that sends it, with the session's handles."
    >
      <Link testID="identity-transitions-open-create" title="Identity create" screen="identity-create" />
      <Link testID="identity-transitions-open-top-up" title="Identity top-up (and resume)" screen="identity-top-up" />
      <Link testID="identity-transitions-open-update" title="Identity update (add or disable keys)" screen="identity-update" />
      <Link testID="identity-transitions-open-limits" title="Identity key limits" screen="identity-key-limits" />
      <Link testID="identity-transitions-open-transfer" title="Identity credit transfer (to identity or addresses)" screen="identity-transfer" />
      <Link testID="identity-transitions-open-withdraw" title="Identity credit withdrawal" screen="identity-withdraw" />
    </Section>
  );
}
