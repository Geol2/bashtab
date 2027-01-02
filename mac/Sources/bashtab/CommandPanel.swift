import BashtabCore
import SwiftUI

/// The user's commands and the built-in ones, beside the terminal.
struct CommandPanel: View {
    @ObservedObject var store: Store
    @State private var query = ""
    @FocusState private var typing: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            search.padding(10)
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 6) {
                    if let shell = store.shell {
                        if query.trimmingCharacters(in: .whitespaces).isEmpty { lists(shell) } else { results(shell) }
                    } else {
                        note("SFTP에서는 셸 명령을 쓸 수 없어요.\nget, put, ls 같은 명령을 직접 적어 주세요.")
                    }
                }
                .padding(.horizontal, 10)
                .padding(.bottom, 10)
            }
        }
        .background(Theme.bar)
    }

    private var search: some View {
        HStack(spacing: 7) {
            Image(systemName: "magnifyingglass").font(.system(size: 12)).foregroundStyle(Theme.soft)
            TextField("", text: $query, prompt: Text("하고 싶은 일 찾기").foregroundColor(Theme.soft))
                .textFieldStyle(.plain)
                .font(.system(size: 13))
                .focused($typing)
                .onSubmit {
                    if let shell = store.shell, let first = store.recipes.search(query, shell).first { insert(first, shell) }
                }
                .onExitCommand(perform: clear)
            if !query.isEmpty {
                Tap(action: clear) { _ in Image(systemName: "xmark.circle.fill").font(.system(size: 12)).foregroundStyle(Theme.soft) }
                    .accessibilityLabel("검색 지우기")
            }
        }
        .padding(.horizontal, 10)
        .frame(height: 32)
        .background(Theme.card, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(typing ? Theme.accent : Theme.cardEdge))
    }

    private func clear() {
        query = ""
        store.focusTerminal()
    }

    @ViewBuilder private func results(_ shell: Shell) -> some View {
        let found = store.recipes.search(query, shell)
        note(found.isEmpty ? "맞는 명령을 못 찾았어요. 다른 말로 적어 보세요." : "클릭하면 입력만 돼요. 실행은 Enter")
        ForEach(found) { card($0, shell) }
    }

    @ViewBuilder private func lists(_ shell: Shell) -> some View {
        HStack {
            Text("자주 쓰는 명령").font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.text)
            Spacer()
            Tap { store.editCommands() } label: { on in
                Text("편집").font(.system(size: 12)).foregroundStyle(on ? Theme.text : Theme.soft).padding(4)
            }
        }
        if store.commands.isEmpty { note("'편집'을 눌러 한 줄에 하나씩 적어 주세요") }
        ForEach(store.commands, id: \.name) { group in
            let key = "my:" + group.name
            // the user's own groups start open, the built-in ones folded
            let open = group.name.isEmpty || !store.toggled.contains(key)
            if !group.name.isEmpty { header(group.name, group.items.count, key, open) }
            if open {
                ForEach(Array(group.items.enumerated()), id: \.offset) { _, c in mine(c) }
            }
        }
        Theme.line.frame(height: 1).padding(.top, 6)
        note("명령 모음 · 클릭하면 입력만 돼요")
        ForEach(store.recipes.groups(shell), id: \.name) { group in
            let key = "all:" + group.name
            let open = store.toggled.contains(key)
            header(group.name, group.items.count, key, open)
            if open { ForEach(group.items) { card($0, shell) } }
        }
    }

    private func note(_ text: String) -> some View {
        Text(text).font(.system(size: 11)).foregroundStyle(Theme.soft).padding(.vertical, 2)
    }

    private func header(_ name: String, _ count: Int, _ key: String, _ open: Bool) -> some View {
        Tap { store.toggled.formSymmetricDifference([key]) } label: { hovered in
            HStack(spacing: 8) {
                Image(systemName: open ? "chevron.down" : "chevron.right").font(.system(size: 9, weight: .semibold)).frame(width: 12)
                    .foregroundStyle(Theme.soft)
                Text(name).font(.system(size: 12.5)).foregroundStyle(Theme.text)
                Spacer()
                Text("\(count)").font(.system(size: 11)).foregroundStyle(Theme.soft)
            }
            .padding(.horizontal, 6)
            .frame(height: 28)
            .background(hovered ? Theme.hover : .clear, in: RoundedRectangle(cornerRadius: 6))
        }
    }

    private func mine(_ c: Command) -> some View {
        Tap { store.type(c.command + "\r") } label: { hovered in
            VStack(alignment: .leading, spacing: 2) {
                Text(c.name).font(.system(size: 12.5)).foregroundStyle(Theme.text)
                Text(c.command).font(.system(size: 11, design: .monospaced)).foregroundStyle(Theme.soft)
            }
            .lineLimit(1)
            .modifier(CardShape(hovered: hovered))
        }
        .help("클릭하면 바로 실행해요: \(c.command)")
        .contextMenu {
            Button("실행") { store.type(c.command + "\r") }
            Button("입력만 하기 (Enter 없이)") { store.type(c.command) }
            Divider()
            Button("목록 편집…") { store.editCommands() }
        }
    }

    private func card(_ r: Recipe, _ shell: Shell) -> some View {
        Tap { insert(r, shell) } label: { hovered in
            VStack(alignment: .leading, spacing: 4) {
                Text(r.name).font(.system(size: 12.5, weight: .medium)).foregroundStyle(Theme.text)
                Text(r.command(shell) ?? "").font(.system(size: 11, design: .monospaced)).foregroundStyle(Theme.soft)
                Text(r.help(shell)).font(.system(size: 11.5)).foregroundStyle(Theme.soft)
                if !r.caution.isEmpty { Text("주의: \(r.caution)").font(.system(size: 11.5)).foregroundStyle(Theme.accentHover) }
            }
            .multilineTextAlignment(.leading)
            .fixedSize(horizontal: false, vertical: true)
            .modifier(CardShape(hovered: hovered))
        }
    }

    private func insert(_ r: Recipe, _ shell: Shell) {
        if let c = r.command(shell) { store.type(keys(c)) }
    }
}

private struct CardShape: ViewModifier {
    let hovered: Bool
    func body(content: Content) -> some View {
        content
            .padding(.horizontal, 11)
            .padding(.vertical, 8)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(hovered ? Theme.cardHover : Theme.card, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Theme.cardEdge))
    }
}
