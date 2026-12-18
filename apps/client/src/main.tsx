import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import '@fontsource-variable/geist';
import '@fontsource-variable/geist-mono';
import './styles.css';
import './native';
import { App } from './App';
import { hideSplash } from './splash';

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);

// Never stay behind the splash, even if the first state is slow to come.
window.setTimeout(hideSplash, 4000);
