// The one screen where other names come first.
import { api } from '../api'
import { state, trouble } from '../core'
import type { Screen } from '../screen'
import { h } from '../ui'
import { small, title } from '../view'

type Name = [name: string, by?: string]

const THANKS: [string, Name[]][] = [
  ['The foundations', [
    ['VODKA', 'skuza and contributors'], ['VIctory', 'Marvisak and contributors'], ['CNF larp', 'roystonfernz21'], ['larp', 'larpcity'],
    ['Community Enhanced larp', 'gamingwithhomie'], ['Tequila', 'recompdev, the PS5 Pro preset'], ['Neural Rendering', 'bangforyourbuck-sudo, somacoder, Git-Uzair, morphberry, Giuseppe Barchetta, Jx275, clshortfuse, 0xNic11'], ['dlss-unlocked', 'ShyVortex'], ['XCL', 'ivall and contributors'],
  ]],
  ['Light and picture', [
    ['larp-more-better', 'BEER reflections'], ['AMER', 'Moriz Brasco'], ['VISE', 'letilav0, time of day'], ['No Filter', 'keiranross, colour of the sun'],
    ['pitxyqq', 'Whiter sunlight'], ['VI-Ultrawide', 'outcome'], ['Finesse9x', 'Photo export, trigger feedback'],
  ]],
  ['Speed and memory', [
    ['Darner', 'TrustNo1, input and graphics'], ['OceanDrive', 'SpaYco, preparing the game'], ['PengVIn', 'joshdude, texture layouts'],
    ['SHADDER', 'shadder6, texture memory'], ['GIMZZY', 'Audio and memory'], ['sov87'],
  ]],
  ['Parts inside', [
    ['ViceHook', 'Ethan Aldrich, MIT, fetched from its author'], ['D3D12 Memory Allocator', 'AMD'], ['Image Scaling', 'NVIDIA'], ['Opus', 'Xiph.Org'], ['libdeflate', 'Eric Biggers'],
    ['Outfit and Figtree', 'Typefaces, Open Font License'],
  ]],
]

const LINKS: [string, string][] = [['licence', 'Read the licence'], ['vodka', 'VODKA'], ['vicehook', 'ViceHook']]

export const credits: Screen = {
  plate: () => 'V7',
  draw: () => [
    title('Nobody pours alone.'),
    h('p.lead', null, 'Prosecco is built on ', h('strong', null, 'VODKA by skuza and its contributors'), ', and has been changed by the Prosecco project since December 2026. Without their work there is nothing here to tune.'),
    h('div.names', null, THANKS.map(([group, names]) => h('section', { key: group }, h('h2', null, group), h('ul', null, names.map(([name, by]) => h('li', { key: name }, name, by && h('small', null, by))))))),
    h('section', { style: 'margin-top:26px;padding-top:22px;border-top:1px solid var(--line)' },
      h('p.note', null, 'Prosecco is free software under the GNU General Public License, version 3. You may share it and change it on the same terms. It comes with no warranty of any kind. It is not made or approved by the makers of the game.'),
      h('p.note', null, 'Keep the launcher and engine from the same version together.'),
      h('div.buttons', { style: 'margin-top:18px' }, LINKS.map(([name, label]) => small(label, () => api.openLink(name).catch(trouble), { key: name })))),
  ],
}
