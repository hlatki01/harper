<script lang="ts">
import { Button } from 'components';
import { onMount } from 'svelte';
import { Client, type Learned } from '$lib/client';

const DAYS = 14;
const DAY_MS = 86_400_000;
const languageNames = new Intl.DisplayNames(['en'], { type: 'language' });

let learned: Learned = { words: {}, days: {}, samples: {} };

async function load() {
	try {
		learned = await Client.getLearned();
	} catch {
		// Keep what is on screen: the next focus tries again.
	}
}

// The highlighter counts corrections while this window is in the background.
onMount(() => {
	load();
	window.addEventListener('focus', load);
	return () => window.removeEventListener('focus', load);
});

async function forget() {
	await Client.forgetLearned();
	await load();
}

function languageName(code: string): string {
	try {
		return languageNames.of(code) ?? code;
	} catch {
		return code || 'Unknown language';
	}
}

// Days are counted in UTC, so they are shown in UTC too.
function dayLabel(day: number): string {
	return new Date(day * DAY_MS).toLocaleDateString(undefined, {
		day: 'numeric',
		month: 'short',
		timeZone: 'UTC',
	});
}

$: topWords = Object.entries(learned.words)
	.sort((a, b) => b[1] - a[1])
	.slice(0, 10);
$: mostFixed = Math.max(1, ...topWords.map(([, count]) => count));
$: today = Math.floor(Date.now() / DAY_MS);
$: days = Array.from({ length: DAYS }, (_, index) => {
	const day = today - (DAYS - 1 - index);
	return { day, count: learned.days[String(day)] ?? 0 };
});
$: busiestDay = Math.max(1, ...days.map(({ count }) => count));
$: total = Object.values(learned.days).reduce((sum, count) => sum + count, 0);
$: samples = Object.entries(learned.samples).filter(([, texts]) => texts.length > 0);
</script>

<div class="stanza">
  <div class="eyebrow">What Harper learned</div>
  <p class="section-copy">
    Counted from the corrections you accept, on this computer only. Rewrites are not counted.
  </p>

  <div class="learned-total">
    <strong>{total}</strong>
    {total === 1 ? 'correction accepted' : 'corrections accepted'}
  </div>

  {#if total > 0}
    <h3 class="learned-title">Words you fix most</h3>
    {#if topWords.length > 0}
      <ol class="learned-words">
        {#each topWords as [words, count]}
          <li title={`${words}: ${count}`}>
            <span class="learned-word">{words}</span>
            <span class="learned-track">
              <span class="learned-bar" style={`width: ${(count / mostFixed) * 100}%`}></span>
            </span>
            <span class="learned-count">{count}</span>
          </li>
        {/each}
      </ol>
    {:else}
      <p class="result-summary">No single word stood out yet.</p>
    {/if}

    <h3 class="learned-title">Corrections accepted, last {DAYS} days</h3>
    <ol class="learned-days" aria-label={`Corrections accepted per day, last ${DAYS} days`}>
      {#each days as { day, count }}
        <li title={`${dayLabel(day)}: ${count}`} aria-label={`${dayLabel(day)}: ${count}`}>
          <span class="learned-column" style={`height: ${(count / busiestDay) * 100}%`}></span>
        </li>
      {/each}
    </ol>
    <div class="learned-axis">
      <span>{dayLabel(days[0].day)}</span>
      <span>busiest day: {busiestDay}</span>
      <span>{dayLabel(days[DAYS - 1].day)}</span>
    </div>
  {:else}
    <p class="result-summary">
      Nothing yet. Accept a correction (Tab, or a click on a suggestion) and it shows up here.
    </p>
  {/if}

  {#if samples.length > 0}
    <h3 class="learned-title">Your writing samples</h3>
    {#each samples as [language, texts]}
      <details class="learned-samples">
        <summary>{languageName(language)} · {texts.length} of 10</summary>
        <ul>
          {#each texts as text}
            <li>{text}</li>
          {/each}
        </ul>
      </details>
    {/each}
  {/if}

  {#if total > 0}
    <Button unstyled class="button" type="button" on:click={forget}>Forget corrections</Button>
  {/if}
</div>

<style>
  .learned-total {
    color: var(--settings-ink);
    margin: 4px 0 12px;
  }

  .learned-total strong {
    font-size: 28px;
    font-weight: 600;
    margin-right: 6px;
  }

  .learned-title {
    color: var(--settings-ink);
    font-size: 13px;
    font-weight: 600;
    margin: 16px 0 8px;
  }

  .learned-words,
  .learned-days {
    list-style: none;
    margin: 0;
    padding: 0;
  }

  .learned-words li {
    align-items: center;
    display: grid;
    gap: 10px;
    grid-template-columns: minmax(0, 220px) minmax(0, 1fr) 32px;
    padding: 3px 0;
  }

  .learned-word {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .learned-track {
    display: block;
    height: 8px;
  }

  .learned-bar {
    background: var(--settings-accent);
    border-radius: 0 4px 4px 0;
    display: block;
    height: 100%;
    min-width: 2px;
  }

  .learned-count {
    font-variant-numeric: tabular-nums;
    text-align: right;
  }

  .learned-days {
    align-items: flex-end;
    border-bottom: 1px solid var(--settings-line-strong);
    display: flex;
    gap: 2px;
    height: 72px;
    max-width: 520px;
  }

  .learned-days li {
    align-items: flex-end;
    display: flex;
    flex: 1;
    height: 100%;
  }

  .learned-column {
    background: var(--settings-accent);
    border-radius: 4px 4px 0 0;
    display: block;
    width: 100%;
  }

  .learned-axis {
    display: flex;
    font-size: 11px;
    justify-content: space-between;
    max-width: 520px;
    opacity: 0.65;
    padding-top: 4px;
  }

  .learned-samples {
    margin: 4px 0;
  }

  .learned-samples summary {
    cursor: pointer;
  }

  .learned-samples ul {
    margin: 6px 0 10px;
    padding-left: 18px;
  }

  .learned-samples li {
    margin: 4px 0;
    opacity: 0.8;
  }
</style>
