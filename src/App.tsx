// Placeholder entry point until the real shell is wired up.
import { mount, Text, View } from "nsh";
import { Window } from "nsh/desktop";

function App() {
  return (
    <View class="flex-1 items-center justify-center gap-4 bg-background">
      <Text class="text-foreground">Ryza AI</Text>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
