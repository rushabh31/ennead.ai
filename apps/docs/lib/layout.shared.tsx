import type { BaseLayoutProps } from 'fumadocs-ui/layouts/shared';
import { Brand } from '@/components/brand';
import { appName } from './shared';

export function baseOptions(): BaseLayoutProps {
  return {
    nav: {
      title: <Brand name={appName} />,
    },
    githubUrl: 'https://github.com/rushabh31/ennead.ai',
    links: [{ text: 'Docs', url: '/docs', active: 'nested-url' }],
  };
}
