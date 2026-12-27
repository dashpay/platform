/**
 * The contact code an identity shows: its QR code, what a scan of it sends, until when
 * it is valid, and that this device has no record of it, where that is so. All of it is
 * the wallet's to say. ← KotlinExampleApp's `ShownContactCodeContent`.
 */
import React from 'react';
import type { ShownContactCode } from '@dashevo/react-native-sdk';
import { Section } from '../../components/fields';
import { QrCode } from '../wallet/QrCode';
import { Message } from './ContactRequestParts';

const SCAN_TEXT: Record<ShownContactCode['kind'], string> = {
  olderRequest:
    'Scan to send me a contact request. It is accepted automatically for 1 hour.',
  keyExchangeRequest:
    'Scan to send me a private contact request. Requests that came from your code are shown first, ' +
    'and nothing is paid without a tap.',
};

const NOT_RECORDED_MESSAGE =
  'This device could not keep a record of this code. It works, but requests from it will arrive ' +
  'as ordinary ones here. Press showContactCode again to try once more.';

const timeOf = (unixSeconds: number) =>
  new Date(unixSeconds * 1000).toLocaleTimeString([], {
    hour: '2-digit',
    minute: '2-digit',
  });

export function ShownCode({ shown }: { shown: ShownContactCode }) {
  // A code for the older requests has no record on any device, so there is nothing to say of one.
  const lacksRecord = shown.kind === 'keyExchangeRequest' && !shown.recorded;
  return (
    <Section title="Your contact code">
      <QrCode
        testID="dashpay.profile.qr"
        text={shown.code}
        size={300}
        label="QR code of your contact code"
      />
      <Message testID="dashpay.profile.qrKind" tone="plain">
        {SCAN_TEXT[shown.kind]}
      </Message>
      <Message testID="dashpay.profile.qrValidUntil" tone="plain">
        {`Valid until ${timeOf(shown.validUntil)}.`}
      </Message>
      {lacksRecord ? (
        <Message testID="dashpay.profile.qrNotRecorded" tone="waiting">
          {NOT_RECORDED_MESSAGE}
        </Message>
      ) : null}
    </Section>
  );
}
