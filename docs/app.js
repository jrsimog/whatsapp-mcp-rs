(() => {
  'use strict';

  const timers = new WeakMap();
  let lastMessage = '';

  function legacyCopy(text) {
    const previousFocus = document.activeElement;
    const field = Object.assign(document.createElement('textarea'), { value: text });
    field.setAttribute('readonly', '');
    field.style.cssText = 'position:fixed;inset-block-start:0;opacity:0';
    document.body.append(field);
    field.select();
    try {
      return document.execCommand('copy');
    } finally {
      field.remove();
      previousFocus?.focus({ preventScroll: true });
    }
  }

  function report(button, ok) {
    const tip = button.nextElementSibling;
    if (!tip) return;
    clearTimeout(timers.get(button));
    button.removeAttribute('data-copied');
    button.removeAttribute('data-failed');
    let message = ok ? 'Copied' : 'Copy failed';
    if (message === lastMessage) {
      message += '\u00A0';
    }
    lastMessage = message;
    tip.textContent = '';
    void button.offsetWidth;
    button.setAttribute(ok ? 'data-copied' : 'data-failed', '');
    requestAnimationFrame(() => {
      tip.textContent = message;
    });
    timers.set(
      button,
      setTimeout(() => {
        button.removeAttribute('data-copied');
        button.removeAttribute('data-failed');
        tip.textContent = '';
      }, 2000)
    );
  }

  async function copy(button, target) {
    const text = target.matches('input, textarea') ? target.value : target.innerText.trim();
    if (!text) return;
    try {
      await navigator.clipboard.writeText(text);
      report(button, true);
    } catch {
      if (legacyCopy(text)) {
        report(button, true);
      } else {
        report(button, false);
      }
    }
  }

  if ('CommandEvent' in window) {
    document.addEventListener(
      'command',
      (event) => {
        if (event.command && event.command.startsWith('--copy') && event.target) {
          copy(event.source, event.target);
        }
      },
      true
    );
  } else {
    document.addEventListener('click', (event) => {
      if (event.defaultPrevented) return;
      const button = event.target.closest('button[command^="--copy"]');
      if (!button) return;
      const targetId = button.getAttribute('commandfor');
      const target = targetId ? document.getElementById(targetId) : null;
      if (target) {
        copy(button, target);
      }
    });
  }

  for (const tabsRoot of document.querySelectorAll('.tabs')) {
    const tablist = tabsRoot.querySelector('.tablist');
    if (!tablist) continue;
    const tabs = Array.from(tablist.querySelectorAll('[role="tab"]'));
    const panels = Array.from(tabsRoot.querySelectorAll('[role="tabpanel"]'));
    const hasNativeFocusGroup = Object.hasOwn(HTMLElement.prototype, 'focusGroup');

    function activateTab(selectedTab, moveFocus = false) {
      for (const tab of tabs) {
        const isSelected = tab === selectedTab;
        tab.setAttribute('aria-selected', isSelected ? 'true' : 'false');
        tab.toggleAttribute('focusgroupstart', isSelected);
        if (!hasNativeFocusGroup) {
          tab.tabIndex = isSelected ? 0 : -1;
        }
      }
      for (const panel of panels) {
        const matches = panel.getAttribute('aria-labelledby') === selectedTab.id;
        if (matches) {
          panel.hidden = false;
          panel.tabIndex = 0;
        } else {
          panel.setAttribute('hidden', 'until-found');
          panel.removeAttribute('tabindex');
        }
      }
      if (moveFocus) {
        selectedTab.focus();
      }
      try {
        selectedTab.scrollIntoView({ block: 'nearest', inline: 'nearest', container: 'nearest' });
      } catch {
        selectedTab.scrollIntoView({ block: 'nearest', inline: 'nearest' });
      }
    }

    for (const tab of tabs) {
      if (!hasNativeFocusGroup) {
        tab.tabIndex = tab.getAttribute('aria-selected') === 'true' ? 0 : -1;
      }
      tab.addEventListener('click', () => activateTab(tab, false));
      tab.addEventListener('focus', () => {
        if (tab.getAttribute('aria-selected') !== 'true') {
          activateTab(tab, false);
        }
      });
    }

    if (!hasNativeFocusGroup) {
      tablist.addEventListener('keydown', (event) => {
        const currentIndex = tabs.indexOf(document.activeElement);
        if (currentIndex === -1) return;
        let nextIndex = -1;
        if (event.key === 'ArrowRight') {
          nextIndex = (currentIndex + 1) % tabs.length;
        } else if (event.key === 'ArrowLeft') {
          nextIndex = (currentIndex - 1 + tabs.length) % tabs.length;
        } else if (event.key === 'Home') {
          nextIndex = 0;
        } else if (event.key === 'End') {
          nextIndex = tabs.length - 1;
        }
        if (nextIndex !== -1) {
          event.preventDefault();
          activateTab(tabs[nextIndex], true);
        }
      });
    }

    for (const panel of panels) {
      panel.addEventListener('beforematch', () => {
        const ownerId = panel.getAttribute('aria-labelledby');
        const ownerTab = tabs.find((t) => t.id === ownerId);
        if (ownerTab) {
          activateTab(ownerTab, false);
        }
      });
    }
  }

  if (typeof CSS !== 'undefined' && !CSS.supports('animation-timeline', 'scroll()') && 'IntersectionObserver' in window) {
    for (const scroller of document.querySelectorAll('.scroller')) {
      const start = document.createElement('span');
      const end = document.createElement('span');
      for (const sentinel of [start, end]) {
        sentinel.setAttribute('aria-hidden', 'true');
        sentinel.style.cssText = 'flex:none;min-inline-size:1px;min-block-size:1px;pointer-events:none';
      }
      scroller.prepend(start);
      scroller.append(end);
      const observer = new IntersectionObserver(
        (entries) => {
          for (const entry of entries) {
            scroller.classList.toggle(
              entry.target === start ? 'more-start' : 'more-end',
              !entry.isIntersecting
            );
          }
        },
        { root: scroller, rootMargin: '1px' }
      );
      observer.observe(start);
      observer.observe(end);
    }
  }
})();
