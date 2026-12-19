// Inventory (legacy `InventorySheet.svelte`): the player's bag and Ryza's bag
// as two tabs with item quantities, an empty-bag state and slot capacity.
// Bag upgrades stay with the economy work of a later phase.
import { signal, Text, View } from "nsh";
import { t } from "../../i18n";
import { game } from "../../state/game-loop";
import { Segmented } from "../../ui";

type Bag = "you" | "ryza";

export function InventorySheet() {
  const bag = signal<Bag>("you");
  const items = () =>
    bag() === "you" ? game().inventory : game().ryzaInventory;
  const capacity = () =>
    bag() === "you" ? game().bagYouCap : game().bagRyzaCap;

  return (
    <View testID="sheet-inventory" class="gap-3">
      <Segmented<Bag>
        testID="inventory-bags"
        accessibilityLabel={t("inventorysheet.inventory")}
        value={bag()}
        options={[
          {
            value: "you",
            label: t("inventorysheet.your_bag"),
            testID: "bag-you",
          },
          {
            value: "ryza",
            label: t("inventorysheet.ryza_s_bag"),
            testID: "bag-ryza",
          },
        ]}
        onChange={(next) => bag.set(next)}
      />
      <If
        when={items().length > 0}
        else={
          <Text
            testID="bag-empty"
            class="py-6 text-center text-sm text-muted-foreground"
          >
            {t("inventorysheet.bag_is_empty")}
          </Text>
        }
      >
        <View testID="bag-items" class="gap-1.5">
          <Each of={items()} key={(item) => item.id}>
            {(item) => (
              <View
                testID={`item-${item().id}`}
                class="flex-row items-center justify-between rounded-(--radius) border border-border p-2"
              >
                <Text class="text-sm font-medium text-card-foreground">
                  {item().name}
                </Text>
                <Text class="text-sm text-muted-foreground">{`×${item().count}`}</Text>
              </View>
            )}
          </Each>
        </View>
      </If>
      <Text testID="bag-capacity" class="text-xs text-muted-foreground">
        {t("sheet.capacity_0_1", { p0: items().length, p1: capacity() })}
      </Text>
    </View>
  );
}
