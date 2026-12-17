module Test.Data.String.Regex (testStringRegex) where

import Data.String.Regex

import Data.Array.NonEmpty (NonEmptyArray, fromArray)
import Data.Either (isLeft)
import Data.Maybe (Maybe(..), fromJust)
import Data.String.Regex.Flags (dotAll, global, ignoreCase, multiline, noFlags, sticky, unicode)
import Data.String.Regex.Unsafe (unsafeRegex)
import Effect (Effect)
import Effect.Console (log)
import Partial.Unsafe (unsafePartial)
import Prelude (type (~>), Unit, discard, not, show, ($), (<<<), (<>), (==))
import Test.Assert (assert)

testStringRegex :: Effect Unit
testStringRegex = do
  log "regex"
  assert $ test (unsafeRegex "^a" noFlags) "abc"
  assert $ not (test (unsafeRegex "^b" noFlags) "abc")
  assert $ isLeft (regex "+" noFlags)

  log "flags"
  assert $ "quxbarfoobaz" == replace (unsafeRegex "foo" noFlags) "qux" "foobarfoobaz"
  assert $ "quxbarquxbaz" == replace (unsafeRegex "foo" global) "qux" "foobarfoobaz"
  assert $ "quxbarquxbaz" == replace (unsafeRegex "foo" (global <> ignoreCase)) "qux" "foobarFOObaz"
  assert $ "quxbarfoobaz" == replace (unsafeRegex ".foo" dotAll) "qux" "\nfoobarfoobaz"

  log "match"
  assert $ match (unsafeRegex "^abc$" noFlags) "abc" == Just (nea [Just "abc"])
  assert $ match (unsafeRegex "^abc$" noFlags) "xyz" == Nothing

  log "replace"
  assert $ replace (unsafeRegex "-" noFlags) "!" "a-b-c" == "a!b-c"

  log "replace'"
  assert $ replace' (unsafeRegex "-" noFlags) (\_ _ -> "!") "a-b-c" == "a!b-c"
  assert $ replace' (unsafeRegex "(foo)(bar)?" noFlags) (\_ xs -> show xs) "<>" == "<>"
  assert $ replace' (unsafeRegex "(foo)(bar)?" noFlags) (\_ xs -> show xs) "<foo>" == "<[(Just \"foo\"),Nothing]>"
  assert $ replace' (unsafeRegex "(foo)(bar)?" noFlags) (\_ xs -> show xs) "<foobar>" == "<[(Just \"foo\"),(Just \"bar\")]>"
  assert $ replace' (unsafeRegex "@(?<username>\\w+)" noFlags) (\_ xs -> show xs) "@purescript" == "[(Just \"purescript\")]"

  log "search"
  assert $ search (unsafeRegex "b" noFlags) "abc" == Just 1
  assert $ search (unsafeRegex "d" noFlags) "abc" == Nothing

  log "split"
  assert $ split (unsafeRegex "" noFlags) "" == []
  assert $ split (unsafeRegex "" noFlags) "abc" == ["a", "b", "c"]
  assert $ split (unsafeRegex "b" noFlags) "" == [""]
  assert $ split (unsafeRegex "b" noFlags) "abc" == ["a", "c"]

  log "test"
  -- Ensure that we have referential transparency for calls to 'test'. No
  -- global state should be maintained between these two calls:
  let pattern = unsafeRegex "a" (parseFlags "g")
  assert $ test pattern "a"
  assert $ test pattern "a"

  -- Lookarounds and backreferences require the backtracking engine.
  assert $ test (unsafeRegex "foo(?=bar)" noFlags) "foobar"
  assert $ not (test (unsafeRegex "foo(?=bar)" noFlags) "foobaz")
  assert $ test (unsafeRegex "foo(?!bar)" noFlags) "foobaz"
  assert $ not (test (unsafeRegex "foo(?!bar)" noFlags) "foobar")
  assert $ test (unsafeRegex "(\\w+)\\s+\\1" noFlags) "hello hello"
  assert $ not (test (unsafeRegex "(\\w+)\\s+\\1" noFlags) "hello world")

  -- Prefilter soundness: anchored, quantified, multiline, and case-insensitive lookarounds.
  assert $ test (unsafeRegex "^a(?:(?=b)b){2}" noFlags) "abb"
  assert $ not (test (unsafeRegex "^a(?:(?=b)b){2}" noFlags) "abc")
  assert $ test (unsafeRegex "^a((?=b)){2}" noFlags) "ab"
  assert $ not (test (unsafeRegex "^a((?=b)){2}" noFlags) "ac")
  assert $ match (unsafeRegex "^(foo)(?=bar)" noFlags) "foobar" == Just (nea [Just "foo", Just "foo"])
  assert $ match (unsafeRegex "^(foo)(?=bar)" noFlags) "xfoobar" == Nothing
  assert $ test (unsafeRegex "^foo(?=bar)" ignoreCase) "FOOBAR"
  assert $ test (unsafeRegex "^foo(?=bar)" multiline) "xxx\nfoobar"
  assert $ match (unsafeRegex "^(?!foo)([a-z]+)" noFlags) "bar" == Just (nea [Just "bar", Just "bar"])
  assert $ match (unsafeRegex "^(?!foo)([a-z]+)" noFlags) "foobar" == Nothing

  -- Fast DFA path: captures, optional groups, global, sticky, and multiline anchors.
  assert $ match (unsafeRegex "^(a)(b)?(c)" noFlags) "ac" == Just (nea [Just "ac", Just "a", Nothing, Just "c"])
  assert $ match (unsafeRegex "^(a)(b)?(c)" noFlags) "abc" == Just (nea [Just "abc", Just "a", Just "b", Just "c"])
  assert $ match (unsafeRegex "a" global) "ababa" == Just (nea [Just "a", Just "a", Just "a"])
  assert $ match (unsafeRegex "^a" global) "aa" == Just (nea [Just "a"])
  assert $ match (unsafeRegex "^a" (global <> multiline)) "a\na" == Just (nea [Just "a", Just "a"])
  assert $ match (unsafeRegex "a" sticky) "ab" == Just (nea [Just "a"])
  assert $ match (unsafeRegex "a" sticky) "ba" == Nothing
  assert $ match (unsafeRegex "a" (global <> sticky)) "aaba" == Just (nea [Just "a", Just "a"])

  -- Unicode mode across unshifted BMP (< U+D800), shifted BMP (>= U+E000), and supplementary scalars.
  assert $ match (unsafeRegex "^(é|λ|→)+" unicode) "→λé!" == Just (nea [Just "→λé", Just "é"])
  assert $ match (unsafeRegex "^(Ａ|😀)+" unicode) "😀Ａ!" == Just (nea [Just "😀Ａ", Just "Ａ"])
  assert $ test (unsafeRegex "^→(?=\\s)" unicode) "→ x"
  assert $ not (test (unsafeRegex "^→(?=\\s)" unicode) "→x")
  assert $ replace (unsafeRegex "λ|😀" (global <> unicode)) "X" "λ-😀-Ａ" == "X-X-Ａ"
  assert $ search (unsafeRegex "b" unicode) "Ａb" == Just 1
  assert $ search (unsafeRegex "b" unicode) "😀b" == Just 2
  assert $ split (unsafeRegex "" unicode) "😀" == ["😀"]
  assert $ match (unsafeRegex "^(?:a?)" unicode) "b" == Just (nea [Just ""])
  assert $ match (unsafeRegex "^(?: +)" unicode) "   x" == Just (nea [Just "   "])
  assert $ match (unsafeRegex "^(?: +)" unicode) "x" == Nothing

  -- AsciiDfa leftmost-first semantics, end-anchor, lazy quantifiers, and Unicode fallback.
  assert $ match (unsafeRegex "^(?:a|ab)" unicode) "ab" == Just (nea [Just "a"])
  assert $ match (unsafeRegex "^(?:ab|a)" unicode) "ab" == Just (nea [Just "ab"])
  assert $ match (unsafeRegex "^(?:a|ab)c?" unicode) "abc" == Just (nea [Just "a"])
  assert $ match (unsafeRegex "^(?:a|ab)c" unicode) "abc" == Just (nea [Just "abc"])
  assert $ match (unsafeRegex "^a*?" unicode) "aaa" == Just (nea [Just ""])
  assert $ match (unsafeRegex "^(?:a$|ab)" unicode) "a" == Just (nea [Just "a"])
  assert $ match (unsafeRegex "^(?:a$|ab)" unicode) "ab" == Just (nea [Just "ab"])
  assert $ match (unsafeRegex "^(?:ab$|a)" unicode) "abc" == Just (nea [Just "a"])
  assert $ match (unsafeRegex "^(?:[\\p{Ll}_][\\p{L}0-9_']*)" unicode) "foo_1 bar" == Just (nea [Just "foo_1"])
  assert $ match (unsafeRegex "^(?:[\\p{Ll}_][\\p{L}0-9_']*)" unicode) "fooα_1 bar" == Just (nea [Just "fooα_1"])
  assert $ match (unsafeRegex "^(?:[\\p{Ll}_][\\p{L}0-9_']*)" unicode) "αβ bar" == Just (nea [Just "αβ"])
  assert $ match (unsafeRegex "^(?:(?:\\p{Lu}[\\p{L}0-9_']*)\\.)*" unicode) "Data.Map.foo" == Just (nea [Just "Data.Map."])
  assert $ match (unsafeRegex "^(?:(?:\\p{Lu}[\\p{L}0-9_']*)\\.)*" unicode) "lowercase" == Just (nea [Just ""])
  assert $ match (unsafeRegex "^(?:(?:\\p{Lu}[\\p{L}0-9_']*)\\.)*" unicode) "Éoo.bar" == Just (nea [Just "Éoo."])

  -- Single-character lookahead desugaring: (?!A)B and (?=A)B across ASCII and Unicode.
  assert $ match (unsafeRegex "^(?:(?:[:!#$%&*+./<=>?@\\\\^|~-]|(?!\\p{P})\\p{S})+)" unicode) ">>= x" == Just (nea [Just ">>="])
  assert $ match (unsafeRegex "^(?:(?:[:!#$%&*+./<=>?@\\\\^|~-]|(?!\\p{P})\\p{S})+)" unicode) "→∀ x" == Just (nea [Just "→∀"])
  assert $ match (unsafeRegex "^(?:(?:[:!#$%&*+./<=>?@\\\\^|~-]|(?!\\p{P})\\p{S})+)" unicode) "(x)" == Nothing
  assert $ match (unsafeRegex "^(?:(?=[0-5])\\d)+" unicode) "12389" == Just (nea [Just "123"])
  assert $ match (unsafeRegex "^(?:(?!a)[a-z])+" unicode) "bcda" == Just (nea [Just "bcd"])
  assert $ match (unsafeRegex "^(?!a)[a-z]+" unicode) "baca" == Just (nea [Just "baca"])
  assert $ match (unsafeRegex "^(?!a)[a-z]+" unicode) "abca" == Nothing

  -- Repeated regex compilation reuses cached compiled regex cleanly across flags and preserves Left errors.
  assert $ replace (unsafeRegex "[^\\p{L}\\p{N}\\s]" (global <> unicode)) " " "a-b!é1" == "a b é1"
  assert $ replace (unsafeRegex "[^\\p{L}\\p{N}\\s]" (global <> unicode)) " " "x@y#2" == "x y 2"
  assert $ replace (unsafeRegex "a" global) "X" "aba" == "XbX"
  assert $ replace (unsafeRegex "a" noFlags) "X" "aba" == "Xba"
  assert $ isLeft (regex "[" noFlags)
  assert $ isLeft (regex "[" noFlags)
  assert $ isLeft (regex "(unclosed" global)

nea :: Array ~> NonEmptyArray
nea = unsafePartial fromJust <<< fromArray
