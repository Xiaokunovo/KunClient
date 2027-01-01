import { createApp } from 'vue';
import LegalPage from './pages/LegalPage.vue';
import './styles/global.css';

const page = (document.body.dataset.legal || 'privacy') as 'privacy' | 'terms' | 'disclaimer';
createApp(LegalPage, { page }).mount('#app');
