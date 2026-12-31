# Give players quests

A player opens the list of quests with `/quests`, accepts one with a click,
plays and collects a reward with another click. You write the quests in
Studio. It works the same on Java and Bedrock.

**You need** an **Administrator** or **Owner** account and
[an open game](open-a-game.md).

## Your first quest

1. Open [the source of Atoll](https://github.com/raphael-goetz/atoll), choose
   **Code** → **Download ZIP** and unpack the file. You only need the folder
   `parts/quests` in it.
2. In Studio open **Settings** → **Parts** → **Add a part**. Leave
   **Folder** selected, choose that folder and then **Review part**.
3. Choose **Install**, then **Open** in the note that appears. It leads to
   the messages that players read. [Publish them](publish-content.md#publish-it).
4. Open **Content** → **New** → **More kinds** → **Reward**. Name it and
   choose **Create reward**. One coin is the first suggestion.
5. Open **Content** → **Quests** → **New quest**. Name it and choose
   **Create quest**. It asks players to play one round of any game. Beside
   the form you see what they read in their list.
6. Under **Reward**, choose the one you made. Then
   [publish both](publish-content.md#publish-it).
7. Join in Minecraft, type `/quests` and click your quest.
8. Play one round.
9. Type `/quests` and click the quest again.

**It worked if you read "Reward collected" with the name of your quest.**
**Content** → **Quests** now shows **1** under **Finished by**.

## What a quest can ask for

A quest has up to ten steps, one after the other. Choose **What to do** for
each of them:

| Choose | What counts |
| --- | --- |
| **Play rounds** | Every round that ends with a result. With a **Game** or a **Map**, only rounds there count. |
| **Win rounds** | The same, for rounds that the player or their team wins. |
| **Talk to somebody** | A click on one of your characters, in the lobby or in a game. |
| **Find a place** | A click on one of your floating texts. |

You don't need to change anything on the character or the floating text. It
keeps its own conversation or action.

A **Sentence for this step** replaces the text of the quest while a player is
at this step. Use it for a hint, such as where to find somebody.

| Choose | What it does |
| --- | --- |
| **How often** | Once, every day or every week. Weeks begin on Monday. |
| **Quest before this one** | The quest stays hidden until the player has finished the other one. |
| **Own item as the picture** | Players see this item in the list instead of **Picture**. |

A new day begins at midnight of the place under **Settings** →
**A new day begins at midnight in**. Atoll starts with the one of your
computer. Everybody who is online then reads that quests are open again, if
you have a quest for every day or, on a Monday, for every week. Somebody who
has done everything can still collect the reward on a later day.

## Open the list without a command

1. Open **Content** → **New** → **Menu**.
2. Under **Start with**, choose **Quests · for each player**.
3. Let [an item, a character or a floating text](menu-actions.md) open this
   menu, then publish it.

To keep the list and drop the command, turn off **Players can type /quests**
under **Settings** → **Parts** → **Quests**.

## Change or remove a quest

Players finish a quest in the version that they accepted, so a change never
costs them progress. A quest that you remove from Content disappears for new
players. Whoever has accepted it can finish it and collect the reward.

A quest that changes from once to every day stays a quest for once for
everybody who has accepted it before.

## Help one player

1. Open **Players** → **Quests of a player** and find the player by name.
   You see each quest with its state and the step they are at.
2. Under **Let them start over**, choose the quest.
3. Choose **Start this quest over** and confirm it.

They read a message in the game. A reward that they have collected stays
theirs, and the quest does not pay it a second time on the same day or in the
same week. The audit log keeps who did this for whom.

## Good to know

- A player can follow ten quests at the same time and reads a sentence when
  there are too many. There is no way to give up a quest yet.
- The list begins with what can be collected. Then comes what is under way,
  then what is new, with the quests for the day or the week in front.
- The list has room for 256 quests, those of the player first.
- Rewards of quests can hold currency only, like
  [every reward today](menu-buttons.md#plan-a-reward).
- A round counts for the day on which Atoll receives its result. A round that
  ends shortly before midnight can count for the next day.
- To see what the next day brings, start a test network with
  `atoll up --offline-dev --days-ahead 1`.

Do you want to build something like this yourself? The quests use only what
[every part can use](../../crates/atoll-part/README.md). Start from the small
[Beacon Quests](../../examples/parts/beacon-quests/README.md).
