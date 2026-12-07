import Foundation
import Combine

enum FixtureError: Error { case boom }

final class Model: ObservableObject {
    @Published var count = 0
}

var cancellables = Set<AnyCancellable>()

// PassthroughSubject + map/filter
var squares: [Int] = []
let passthrough = PassthroughSubject<Int, Never>()
passthrough
    .map { $0 * $0 }
    .filter { $0 > 1 }
    .sink { squares.append($0) }
    .store(in: &cancellables)
passthrough.send(1)
passthrough.send(2)
passthrough.send(3)

// CurrentValueSubject replays its current value
var current: [Int] = []
let currentSubject = CurrentValueSubject<Int, Never>(10)
currentSubject
    .sink { current.append($0) }
    .store(in: &cancellables)
currentSubject.send(20)

// Just / Fail / Empty
var just: [Int] = []
Just(5).sink { just.append($0) }.store(in: &cancellables)

var failCount = 0
Fail<Int, FixtureError>(error: .boom)
    .sink(receiveCompletion: { completion in
        if case .failure = completion { failCount += 1 }
    }, receiveValue: { _ in })
    .store(in: &cancellables)

var emptyCount = 0
Empty<Int, Never>()
    .sink(receiveCompletion: { completion in
        if case .finished = completion { emptyCount += 1 }
    }, receiveValue: { _ in })
    .store(in: &cancellables)

// compactMap
var compact: [Int] = []
let strings = PassthroughSubject<String, Never>()
strings
    .compactMap { Int($0) }
    .sink { compact.append($0) }
    .store(in: &cancellables)
strings.send("1")
strings.send("x")
strings.send("3")

// @Published + ObservableObject + assign
let model = Model()
var willCount = 0
model.objectWillChange
    .sink { willCount += 1 }
    .store(in: &cancellables)
model.count = 1
model.count = 2
let assignSubject = PassthroughSubject<Int, Never>()
assignSubject
    .assign(to: \.count, on: model)
    .store(in: &cancellables)
assignSubject.send(7)

func join(_ values: [Int]) -> String {
    values.map { String($0) }.joined(separator: ",")
}

print("COMBINE squares=\(join(squares)) current=\(join(current)) just=\(join(just)) fail=\(failCount) empty=\(emptyCount) compact=\(join(compact)) count=\(model.count) will=\(willCount)")
